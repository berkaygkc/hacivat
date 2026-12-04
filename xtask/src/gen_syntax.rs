//! `cargo xtask gen-syntax [--check] [--grammar <dir>] [--out <dir>]` (M5 Task 3;
//! SQL-PARSE-02 data, P-01, R-M5-32): reads `crates/sql/sql-parser/grammar/*.ungram` (the
//! complete `core.ungram` first, then the per-dialect fragments by name) and writes
//! `crates/sql/sql-syntax/src/generated/{kinds,nodes,visit}.rs`.
//!
//! Follows `gen-pg-visitor` (`--check` regenerates in memory and fails when a checked-in file
//! differs; no external tool but `rustfmt`; anything the reader does not understand is an
//! error, never a silently skipped rule).
//!
//! **The grammar files.** They are read as one grammar (a fragment names core rules, and
//! `ungrammar` refuses an undefined name), so a rule defined twice is an error. The conventions
//! are `core.ungram`'s header:
//! - a rule `FooBar` is the node kind `FOO_BAR` and the typed node `ast::FooBar`;
//! - a rule whose body is only an alternation of other rules (`Stmt`, `Expr`, …) is a typed
//!   enum `ast::Stmt` with no node kind; its **category kind** (`STMT`, `EXPR`) is never a tree
//!   kind and only names "any member" in the required-child metadata;
//! - an upper-case quoted word is a keyword (a `WORD` token matched ASCII case-insensitively,
//!   accessor `select_kw()`); punctuation and the generic tokens (`'op'`, `'ident'`,
//!   `'string'`, `'number'`, `'param'`, `'var'`) are the lexer's kinds (`l_paren_token()`,
//!   `ident_token()`, …); `'::'` is an `OP` token with that text (`colon_colon_token()`).
//!
//! **Kind order** (the `repr`): the token kinds (the lexer's, then the parser's `IDENT`), `ERROR`,
//! `core.ungram`'s node rules in definition order, the statement nodes declared ahead for Tasks
//! 13-17 (`DECLARED_AHEAD`, in Task 1a's order, whether or not a fragment defines them yet), the
//! other fragment nodes in file then definition order, and the categories last. The names equal
//! Task 1a's hand-written ones (`sql-syntax` test `generated_kinds_equal_the_t1a_names`).
//!
//! **Accessors** (rust-analyzer `ungrammar` style): every child accessor answers `Option` or an
//! iterator, so a tolerant tree with missing clauses reads safely.
//! - An unlabelled child type that occurs once is `foo()` (the first direct child castable to
//!   it); one that may occur more than once is `foos()` (every such child).
//! - A labelled node (`lhs:Expr`) is read by position: the n-th direct child castable to its
//!   type, where n counts the same-typed children before it. The generator refuses a label
//!   whose position is not fixed (an optional or overlapping child of the type before it, or an
//!   optional label followed by one).
//! - A labelled token alternation (`op:('UNION' | 'EXCEPT')`) is `op()`, the first matching
//!   token; a labelled mix of tokens and nodes is `op()` over `SyntaxElement`.
//! - An unlabelled single accessor whose type a different child could also cast to (`InExpr`'s
//!   `SubqueryExpr`, also an `Expr`) is **not generated**: it would answer the wrong child. The
//!   typed node's doc names it; a wrapper node in the grammar (or labels over one type) fixes
//!   it.
//!
//! **Required children** (`validate_strict`, alg/11 :108): per node kind, every direct child
//! that every reading of the rule requires (not under `?`, `*` or only some alternatives), in
//! order, a kind repeated as often as it is required; a typed-enum child is its category.
//!
//! **Visitors** (R-M5-32): `Visit` (one method per node kind with a walk-through default) and
//! `VisitExhaustive` (one method per node kind and `leave`, **no** default bodies, so a new node
//! kind breaks every exhaustive visitor's build). Both are driven by an iterative pre-order walk
//! (`rowan`'s preorder: no frame per tree level), so a 100,000-deep `a + a + …` chain cannot
//! overflow the walker's stack.
//!
//! Every generated file starts with `// grammar-digest: fnv1a-64:<hex>` of the grammar files
//! (`<file name>\n<text with LF line ends>\n` each, in the generator's order), which
//! `sql-syntax`'s `generated_code_is_fresh` compares before it runs the generator itself.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use anyhow::{Context, Result, anyhow, bail, ensure};
use ungrammar::{Grammar, Rule};

/// The grammar directory, relative to the workspace root.
pub const GRAMMAR_DIR: &str = "crates/sql/sql-parser/grammar";
/// The generated files' directory, relative to the workspace root.
pub const OUT_DIR: &str = "crates/sql/sql-syntax/src/generated";
/// The generated files, in `OUT_DIR`.
pub const OUT_FILES: [&str; 4] = ["kinds.rs", "nodes.rs", "visit.rs", "visit_list.rs"];

/// The most alternatives one rule may expand into for `required_alternatives`; a rule past it
/// is refused (factor it into nodes) rather than generating a huge table.
pub const MAX_ALTERNATIVES: usize = 64;

/// The tolerant parser's placeholder nodes: they keep a tree lossless where something was
/// missing or unknown, and never satisfy a requirement (`SyntaxKind::is_placeholder`).
const PLACEHOLDERS: [&str; 3] = ["MISSING_EXPR", "UNKNOWN_STMT", "UNKNOWN_ALTER_ACTION"];

/// Accessor names a rule or a label may not take: `AstNode`'s methods and the derived traits'
/// (a generated `syntax()` would shadow the trait's).
const RESERVED_METHODS: [&str; 8] = [
    "syntax", "cast", "can_cast", "clone", "eq", "ne", "hash", "fmt",
];

/// A token kind: its name, the `sql_lexer::TokenKind` it mirrors, and its doc line.
struct TokenRow {
    kind: &'static str,
    lexer: Option<&'static str>,
    doc: &'static str,
}

const fn lexed(kind: &'static str, lexer: &'static str) -> TokenRow {
    TokenRow {
        kind,
        lexer: Some(lexer),
        doc: "",
    }
}

/// The token kinds, in `repr` order (Task 1a's): two parser kinds, the lexer's kinds, then the
/// parser's `IDENT` remap. Token kinds must fit a 256-wide `TokenSet` (alg/11 :116).
const TOKENS: [TokenRow; 36] = [
    TokenRow {
        kind: "TOMBSTONE",
        lexer: None,
        doc: "A deleted event (the parser's build phase skips it).",
    },
    TokenRow {
        kind: "EOF",
        lexer: None,
        doc: "The end of the input (never in a tree).",
    },
    lexed("WHITESPACE", "Whitespace"),
    lexed("NEWLINE", "Newline"),
    lexed("LINE_COMMENT", "LineComment"),
    lexed("BLOCK_COMMENT", "BlockComment"),
    lexed("HINT_COMMENT", "HintComment"),
    lexed("EXECUTABLE_COMMENT", "ExecutableComment"),
    lexed("WORD", "Word"),
    lexed("QUOTED_IDENT", "QuotedIdent"),
    lexed("UNICODE_QUOTED_IDENT", "UnicodeQuotedIdent"),
    lexed("STRING", "String"),
    lexed("DOLLAR_STRING", "DollarString"),
    lexed("NUMBER", "Number"),
    lexed("BIT_STRING", "BitString"),
    lexed("HEX_STRING", "HexString"),
    lexed("INLINE_DATA", "InlineData"),
    lexed("POSITIONAL_PARAM", "PositionalParam"),
    lexed("QUESTION_PARAM", "QuestionParam"),
    lexed("NAMED_PARAM", "NamedParam"),
    lexed("USER_VAR", "UserVar"),
    lexed("SYSTEM_VAR", "SystemVar"),
    lexed("CLIENT_VAR", "ClientVar"),
    lexed("OP", "Op"),
    lexed("L_PAREN", "LParen"),
    lexed("R_PAREN", "RParen"),
    lexed("L_BRACK", "LBracket"),
    lexed("R_BRACK", "RBracket"),
    lexed("L_BRACE", "LBrace"),
    lexed("R_BRACE", "RBrace"),
    lexed("COMMA", "Comma"),
    lexed("SEMICOLON", "Semicolon"),
    lexed("DOT", "Dot"),
    lexed("CLIENT_COMMAND", "ClientCommand"),
    lexed("UNKNOWN", "Unknown"),
    TokenRow {
        kind: "IDENT",
        lexer: None,
        doc: "A word (keyword or not) or quoted name in an identifier position (the parser's \
              remap).",
    },
];

/// The statement nodes Task 1a declared ahead of their dialect fragments (Tasks 13-17), in
/// Task 1a's order. `core.ungram` never defines them; a fragment may.
const DECLARED_AHEAD: [&str; 43] = [
    "CREATE_SEQUENCE_STMT",
    "ALTER_SEQUENCE_STMT",
    "CREATE_TYPE_STMT",
    "CREATE_DOMAIN_STMT",
    "CREATE_EXTENSION_STMT",
    "CREATE_POLICY_STMT",
    "CREATE_EVENT_STMT",
    "CREATE_VIRTUAL_TABLE_STMT",
    "CREATE_USER_STMT",
    "CREATE_ROLE_STMT",
    "ALTER_STMT",
    "RENAME_STMT",
    "COMMENT_STMT",
    "RESET_STMT",
    "USE_STMT",
    "XA_STMT",
    "COPY_STMT",
    "LOAD_DATA_STMT",
    "CALL_STMT",
    "DO_STMT",
    "LOCK_STMT",
    "UNLOCK_STMT",
    "VACUUM_STMT",
    "ANALYZE_STMT",
    "REINDEX_STMT",
    "PRAGMA_STMT",
    "ATTACH_STMT",
    "DETACH_STMT",
    "PREPARE_STMT",
    "EXECUTE_STMT",
    "DEALLOCATE_STMT",
    "DECLARE_CURSOR_STMT",
    "FETCH_STMT",
    "CLOSE_STMT",
    "LISTEN_STMT",
    "UNLISTEN_STMT",
    "NOTIFY_STMT",
    "DISCARD_STMT",
    "REFRESH_MATVIEW_STMT",
    "HANDLER_STMT",
    "ADMIN_STMT",
    "COMPOUND_STMT",
    "CHECKPOINT_STMT",
];

/// Rust keywords, refused as a label (an accessor name).
const RUST_KEYWORDS: [&str; 51] = [
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while", "abstract", "become", "box", "do", "final", "macro",
    "override", "priv", "typeof", "unsized", "virtual", "yield", "try",
];

// ---------------------------------------------------------------- input

/// One grammar file: its name and its text (LF line ends).
#[derive(Debug, Clone)]
pub struct GrammarFile {
    pub name: String,
    pub text: String,
}

/// Every `*.ungram` file of `dir`, sorted (`core.ungram` first).
pub fn grammar_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "ungram"))
        .collect();
    files.sort_by_key(|p| (p.file_name() != Some("core.ungram".as_ref()), p.clone()));
    Ok(files)
}

/// Reads the grammar files of `dir` (`core.ungram` first; CRLF read as LF).
pub fn load(dir: &Path) -> Result<Vec<GrammarFile>> {
    let paths = grammar_files(dir).with_context(|| dir.display().to_string())?;
    ensure!(
        paths.first().and_then(|p| p.file_name()) == Some("core.ungram".as_ref()),
        "{}: no core.ungram",
        dir.display()
    );
    paths
        .iter()
        .map(|p| {
            let text = std::fs::read_to_string(p).with_context(|| p.display().to_string())?;
            Ok(GrammarFile {
                name: p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                text: text.replace("\r\n", "\n"),
            })
        })
        .collect()
}

/// The digest line every generated file starts with.
pub fn digest_line(files: &[GrammarFile]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for f in files {
        for b in f
            .name
            .bytes()
            .chain(std::iter::once(b'\n'))
            .chain(f.text.bytes())
            .chain(std::iter::once(b'\n'))
        {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    format!("// grammar-digest: fnv1a-64:{h:016x}")
}

/// A rule's definition site: its name, its file and the comment lines right above it.
#[derive(Debug, Clone)]
struct Def {
    name: String,
    file: usize,
    doc: Vec<String>,
}

/// Every rule head (`Name =` at the start of a line) of every file, in order.
fn scan_defs(files: &[GrammarFile]) -> Result<Vec<Def>> {
    let mut defs = Vec::new();
    for (fi, f) in files.iter().enumerate() {
        let mut doc: Vec<String> = Vec::new();
        for line in f.text.lines() {
            if let Some(c) = line.strip_prefix("//") {
                doc.push(c.strip_prefix(' ').unwrap_or(c).to_string());
                continue;
            }
            let head = line.split_once('=').and_then(|(n, _)| {
                let n = n.trim_end();
                (line.starts_with(|c: char| c.is_ascii_alphabetic())
                    && n.chars().all(|c| c.is_ascii_alphanumeric()))
                .then(|| n.to_string())
            });
            if let Some(name) = head {
                defs.push(Def {
                    name,
                    file: fi,
                    doc: std::mem::take(&mut doc),
                });
            } else {
                doc.clear();
            }
        }
    }
    Ok(defs)
}

/// Parses the files as one grammar; an error is located in its file.
fn parse_all(files: &[GrammarFile]) -> Result<Grammar> {
    let mut text = String::new();
    let mut starts = Vec::new();
    for f in files {
        starts.push(text.lines().count());
        text.push_str(&f.text);
        if !text.ends_with('\n') {
            text.push('\n');
        }
    }
    text.parse::<Grammar>().map_err(|e| {
        let msg = e.to_string();
        // `line:col: message`, 1-based, through the concatenation.
        let located = msg.split_once(':').and_then(|(l, rest)| {
            let line: usize = l.parse().ok()?;
            let fi = starts.iter().rposition(|s| *s < line)?;
            Some(format!("{}:{}:{rest}", files[fi].name, line - starts[fi]))
        });
        anyhow!("{}", located.unwrap_or(msg))
    })
}

// ---------------------------------------------------------------- names

/// `SELECT_STMT` for `SelectStmt`.
pub fn upper_snake(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if i > 0 && c.is_ascii_uppercase() {
            out.push('_');
        }
        out.push(c.to_ascii_uppercase());
    }
    out
}

/// `select_stmt` for `SelectStmt`.
pub fn snake(name: &str) -> String {
    upper_snake(name).to_ascii_lowercase()
}

/// `SelectStmt` for `SELECT_STMT`.
pub fn camel(kind: &str) -> String {
    kind.split('_')
        .map(|w| {
            let mut cs = w.chars();
            match cs.next() {
                Some(c) => c.to_ascii_uppercase().to_string() + &cs.as_str().to_ascii_lowercase(),
                None => String::new(),
            }
        })
        .collect()
}

/// The plural accessor name: `exprs`, `aliases`… a name already ending in `s` stays
/// (`array_bounds`), a consonant + `y` becomes `ies`.
pub fn plural(snake: &str) -> String {
    if snake.ends_with('s') {
        snake.to_string()
    } else if let Some(stem) = snake.strip_suffix('y')
        && !stem.ends_with(['a', 'e', 'i', 'o', 'u'])
    {
        format!("{stem}ies")
    } else {
        format!("{snake}s")
    }
}

fn is_keyword_literal(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_uppercase())
        && s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

// ---------------------------------------------------------------- tokens

/// What a grammar token literal matches in a tree.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Matcher {
    /// Token kinds (punctuation, generic tokens).
    kinds: Vec<&'static str>,
    /// `WORD` tokens with this text, ASCII case-insensitively.
    keywords: Vec<String>,
    /// `OP` tokens with exactly this text.
    ops: Vec<&'static str>,
}

impl Matcher {
    fn add(&mut self, other: Matcher) {
        for k in other.kinds {
            if !self.kinds.contains(&k) {
                self.kinds.push(k);
            }
        }
        for k in other.keywords {
            if !self.keywords.contains(&k) {
                self.keywords.push(k);
            }
        }
        for k in other.ops {
            if !self.ops.contains(&k) {
                self.ops.push(k);
            }
        }
    }

    /// A `TokenReq` struct literal (promotable to a `'static` table, unlike a `const fn`
    /// call).
    fn literal(&self) -> String {
        let kinds: Vec<String> = self.kinds.iter().map(|k| k.to_string()).collect();
        let kws: Vec<String> = self.keywords.iter().map(|k| format!("{k:?}")).collect();
        let ops: Vec<String> = self.ops.iter().map(|k| format!("{k:?}")).collect();
        format!(
            "TokenReq {{ kinds: &[{}], keywords: &[{}], ops: &[{}] }}",
            kinds.join(", "),
            kws.join(", "),
            ops.join(", ")
        )
    }

    /// The arguments of `support::token` / `support::element`.
    fn args(&self) -> String {
        let kinds: Vec<String> = self
            .kinds
            .iter()
            .map(|k| format!("SyntaxKind::{k}"))
            .collect();
        let kws: Vec<String> = self.keywords.iter().map(|k| format!("{k:?}")).collect();
        let ops: Vec<String> = self.ops.iter().map(|k| format!("{k:?}")).collect();
        format!(
            "&[{}], &[{}], &[{}]",
            kinds.join(", "),
            kws.join(", "),
            ops.join(", ")
        )
    }
}

/// The matcher and the accessor name of one token literal.
fn token_literal(lit: &str) -> Result<(Matcher, String)> {
    let kinds = |ks: &[&'static str], m: &str| {
        (
            Matcher {
                kinds: ks.to_vec(),
                ..Matcher::default()
            },
            m.to_string(),
        )
    };
    Ok(match lit {
        "(" => kinds(&["L_PAREN"], "l_paren_token"),
        ")" => kinds(&["R_PAREN"], "r_paren_token"),
        "[" => kinds(&["L_BRACK"], "l_brack_token"),
        "]" => kinds(&["R_BRACK"], "r_brack_token"),
        // ## m5-t16d: MySQL's/MariaDB's ODBC escapes (`{d '…'}`).
        "{" => kinds(&["L_BRACE"], "l_brace_token"),
        "}" => kinds(&["R_BRACE"], "r_brace_token"),
        "," => kinds(&["COMMA"], "comma_token"),
        ";" => kinds(&["SEMICOLON"], "semicolon_token"),
        "." => kinds(&["DOT"], "dot_token"),
        "op" => kinds(&["OP"], "op_token"),
        "ident" => kinds(
            &["IDENT", "QUOTED_IDENT", "UNICODE_QUOTED_IDENT"],
            "ident_token",
        ),
        "string" => kinds(
            &["STRING", "DOLLAR_STRING", "BIT_STRING", "HEX_STRING"],
            "string_token",
        ),
        "number" => kinds(&["NUMBER"], "number_token"),
        "param" => kinds(
            &["POSITIONAL_PARAM", "QUESTION_PARAM", "NAMED_PARAM"],
            "param_token",
        ),
        "var" => kinds(&["USER_VAR", "SYSTEM_VAR"], "var_token"),
        "::" => (
            Matcher {
                ops: vec!["::"],
                ..Matcher::default()
            },
            "colon_colon_token".to_string(),
        ),
        kw if is_keyword_literal(kw) => (
            Matcher {
                keywords: vec![kw.to_string()],
                ..Matcher::default()
            },
            format!("{}_kw", kw.to_ascii_lowercase()),
        ),
        other => bail!("unknown token literal '{other}'"),
    })
}

// ---------------------------------------------------------------- the model

/// One accessor of a typed node.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Field {
    /// The first direct child castable to `ty`.
    Child { method: String, ty: String },
    /// Every direct child castable to `ty`.
    Children { method: String, ty: String },
    /// The `index`-th direct child castable to `ty` (a labelled node).
    Nth {
        method: String,
        ty: String,
        index: usize,
    },
    /// The first direct child token the matcher takes.
    Token { method: String, m: Matcher },
    /// The first direct child that is a matching token or a node castable to one of `tys`.
    Element {
        method: String,
        m: Matcher,
        tys: Vec<String>,
    },
}

impl Field {
    fn method(&self) -> &str {
        match self {
            Field::Child { method, .. }
            | Field::Children { method, .. }
            | Field::Nth { method, .. }
            | Field::Token { method, .. }
            | Field::Element { method, .. } => method,
        }
    }
}

#[derive(Debug, Clone)]
struct NodeModel {
    /// The typed node's name (`SelectStmt`).
    name: String,
    /// Its kind (`SELECT_STMT`).
    kind: String,
    /// The file that defines its rule; `None` for a statement declared ahead and not defined.
    file: Option<String>,
    doc: Vec<String>,
    fields: Vec<Field>,
    /// Accessors not generated because another child could answer them (see the module doc).
    ambiguous: Vec<String>,
    /// Required direct children: node kinds and categories (the part common to every
    /// alternative).
    required: Vec<String>,
    /// Every reading of the rule as an ordered list of required elements (`None`: no rule).
    alternatives: Option<Vec<Vec<ReqG>>>,
    /// ## m5-t04b (carry M-c): the closed set of direct children the rule allows (concrete
    /// node kinds, typed enums flattened, and every token literal of the rule); `None`: no
    /// rule.
    allowed: Option<(BTreeSet<String>, Matcher)>,
}

/// One required element of an alternative: a node kind or category, or a token set.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ReqG {
    Node(String),
    Token(Matcher),
}

#[derive(Debug, Clone)]
struct EnumModel {
    name: String,
    category: String,
    file: String,
    doc: Vec<String>,
    /// `(variant, member type)`.
    variants: Vec<(String, String)>,
}

#[derive(Debug)]
struct Model {
    /// Node kinds in `repr` order, `ERROR` excluded (it has no typed node).
    nodes: Vec<NodeModel>,
    enums: Vec<EnumModel>,
}

/// One node occurrence in a rule, in document order.
#[derive(Debug, Clone)]
struct Occ {
    ty: String,
    /// Present exactly once in every reading of the rule (not under `?`, `*` or `|`).
    certain: bool,
    label: Option<String>,
}

struct Lowering<'a> {
    g: &'a Grammar,
    /// Every type's kind set (a node: itself; an enum: its members', recursively).
    kinds: &'a BTreeMap<String, BTreeSet<String>>,
    /// Type name → kind or category name.
    kind_name: &'a BTreeMap<String, String>,
}

/// The rule under any number of `?`.
fn strip_opt(r: &Rule) -> (&Rule, bool) {
    let mut r = r;
    let mut opt = false;
    while let Rule::Opt(inner) = r {
        r = inner;
        opt = true;
    }
    (r, opt)
}

/// The tokens of a token-only alternation (`'A' | 'B'`, possibly optional), or `None`.
fn token_alternatives(g: &Grammar, r: &Rule) -> Option<Vec<String>> {
    match strip_opt(r).0 {
        Rule::Token(t) => Some(vec![g[*t].name.clone()]),
        Rule::Alt(alts) => {
            let mut out = Vec::new();
            for a in alts {
                out.extend(token_alternatives(g, a)?);
            }
            Some(out)
        }
        _ => None,
    }
}

/// What a labelled rule is.
enum LabelShape<'r> {
    /// A node, `optional` when under `?`.
    Node { ty: String, optional: bool },
    /// Only tokens.
    Tokens(Vec<String>),
    /// Tokens and nodes (alternatives of single tokens or single nodes).
    Mixed {
        tokens: Vec<String>,
        tys: Vec<String>,
        inner: &'r Rule,
    },
}

fn label_shape<'r>(g: &Grammar, label: &str, r: &'r Rule) -> Result<LabelShape<'r>> {
    let (inner, optional) = strip_opt(r);
    if let Rule::Node(n) = inner {
        return Ok(LabelShape::Node {
            ty: g[*n].name.clone(),
            optional,
        });
    }
    if let Some(tokens) = token_alternatives(g, r) {
        return Ok(LabelShape::Tokens(tokens));
    }
    if let Rule::Alt(alts) = inner {
        let mut tokens = Vec::new();
        let mut tys = Vec::new();
        for a in alts {
            match a {
                Rule::Token(t) => tokens.push(g[*t].name.clone()),
                Rule::Node(n) => tys.push(g[*n].name.clone()),
                _ => bail!(
                    "label `{label}:` over an alternative that is neither one token nor one \
                     node"
                ),
            }
        }
        return Ok(LabelShape::Mixed { tokens, tys, inner });
    }
    bail!("label `{label}:` over a rule the generator does not read (a list or a sequence)")
}

impl Lowering<'_> {
    fn kinds_of(&self, ty: &str) -> &BTreeSet<String> {
        &self.kinds[ty]
    }

    fn overlaps(&self, a: &str, b: &str) -> bool {
        !self.kinds_of(a).is_disjoint(self.kinds_of(b))
    }

    /// Node occurrences in document order.
    fn occs(&self, r: &Rule, certain: bool, out: &mut Vec<Occ>) -> Result<()> {
        match r {
            Rule::Labeled { label, rule } => match label_shape(self.g, label, rule)? {
                LabelShape::Node { ty, optional } => out.push(Occ {
                    ty,
                    certain: certain && !optional,
                    label: Some(label.clone()),
                }),
                LabelShape::Tokens(_) => {}
                LabelShape::Mixed { inner, .. } => self.occs(inner, false, out)?,
            },
            Rule::Node(n) => out.push(Occ {
                ty: self.g[*n].name.clone(),
                certain,
                label: None,
            }),
            Rule::Token(_) => {}
            Rule::Seq(rs) => {
                for r in rs {
                    self.occs(r, certain, out)?;
                }
            }
            Rule::Alt(rs) => {
                for r in rs {
                    self.occs(r, false, out)?;
                }
            }
            Rule::Opt(r) | Rule::Rep(r) => self.occs(r, false, out)?,
        }
        Ok(())
    }

    /// Unlabelled node counts: `(max count in one reading, may repeat)`.
    fn counts(&self, r: &Rule) -> Result<BTreeMap<String, (usize, bool)>> {
        let mut out: BTreeMap<String, (usize, bool)> = BTreeMap::new();
        match r {
            Rule::Labeled { label, rule } => {
                if let LabelShape::Mixed { inner, .. } = label_shape(self.g, label, rule)? {
                    out = self.counts(inner)?;
                }
            }
            Rule::Node(n) => {
                out.insert(self.g[*n].name.clone(), (1, false));
            }
            Rule::Token(_) => {}
            Rule::Seq(rs) => {
                for r in rs {
                    for (ty, (n, many)) in self.counts(r)? {
                        let e = out.entry(ty).or_insert((0, false));
                        e.0 += n;
                        e.1 |= many;
                    }
                }
            }
            Rule::Alt(rs) => {
                for r in rs {
                    for (ty, (n, many)) in self.counts(r)? {
                        let e = out.entry(ty).or_insert((0, false));
                        e.0 = e.0.max(n);
                        e.1 |= many;
                    }
                }
            }
            Rule::Opt(r) => out = self.counts(r)?,
            Rule::Rep(r) => {
                out = self.counts(r)?;
                for v in out.values_mut() {
                    v.1 = true;
                }
            }
        }
        Ok(out)
    }

    /// Required direct children (kind or category names), in order.
    fn required(&self, r: &Rule) -> Vec<String> {
        match r {
            Rule::Labeled { rule, .. } => self.required(rule),
            Rule::Node(n) => vec![self.kind_name[&self.g[*n].name].clone()],
            Rule::Token(_) | Rule::Opt(_) | Rule::Rep(_) => Vec::new(),
            Rule::Seq(rs) => rs.iter().flat_map(|r| self.required(r)).collect(),
            Rule::Alt(rs) => {
                let mut branches: Vec<Vec<String>> = rs.iter().map(|r| self.required(r)).collect();
                let first = branches.remove(0);
                let mut out = Vec::new();
                for k in first {
                    if branches.iter().all(|b| b.contains(&k)) {
                        for b in &mut branches {
                            if let Some(i) = b.iter().position(|x| *x == k) {
                                b.remove(i);
                            }
                        }
                        out.push(k);
                    }
                }
                out
            }
        }
    }

    /// Every reading of `r` as an ordered list of required elements: a sequence concatenates,
    /// `?` and `*` require nothing, an alternation's single-token branches merge into one token
    /// set and its other branches each become alternatives; past `MAX_ALTERNATIVES` the rule is
    /// refused.
    fn alternatives(&self, node: &str, r: &Rule) -> Result<Vec<Vec<ReqG>>> {
        let out = match r {
            Rule::Labeled { rule, .. } => self.alternatives(node, rule)?,
            Rule::Node(n) => vec![vec![ReqG::Node(self.kind_name[&self.g[*n].name].clone())]],
            Rule::Token(t) => vec![vec![ReqG::Token(token_literal(&self.g[*t].name)?.0)]],
            Rule::Opt(_) | Rule::Rep(_) => vec![Vec::new()],
            Rule::Seq(rs) => {
                let mut acc: Vec<Vec<ReqG>> = vec![Vec::new()];
                for r in rs {
                    let next = self.alternatives(node, r)?;
                    let mut prod = Vec::new();
                    for a in &acc {
                        for b in &next {
                            let mut v = a.clone();
                            v.extend(b.iter().cloned());
                            prod.push(v);
                        }
                    }
                    ensure!(
                        prod.len() <= MAX_ALTERNATIVES,
                        "{node}: more than {MAX_ALTERNATIVES} required-child alternatives"
                    );
                    acc = prod;
                }
                acc
            }
            Rule::Alt(rs) => {
                let mut tokens = Matcher::default();
                let mut any_token = false;
                let mut rest = Vec::new();
                for b in rs {
                    if !matches!(b, Rule::Opt(_))
                        && let Some(ts) = token_alternatives(self.g, b)
                    {
                        for t in ts {
                            tokens.add(token_literal(&t)?.0);
                        }
                        any_token = true;
                    } else {
                        rest.extend(self.alternatives(node, b)?);
                    }
                }
                let mut out = Vec::new();
                if any_token {
                    out.push(vec![ReqG::Token(tokens)]);
                }
                out.extend(rest);
                out
            }
        };
        let mut dedup: Vec<Vec<ReqG>> = Vec::new();
        for a in out {
            if !dedup.contains(&a) {
                dedup.push(a);
            }
        }
        ensure!(
            dedup.len() <= MAX_ALTERNATIVES,
            "{node}: more than {MAX_ALTERNATIVES} required-child alternatives"
        );
        Ok(dedup)
    }

    /// ## m5-t04b (carry M-c): every direct child a rule allows, wherever it appears in the
    /// rule (under `?`, `*`, `|` or a label): the concrete node kinds of every node reference
    /// (a typed enum's members, flattened) and one matcher over every token literal.
    fn allowed(&self, r: &Rule, nodes: &mut BTreeSet<String>, tokens: &mut Matcher) -> Result<()> {
        match r {
            Rule::Labeled { rule, .. } => self.allowed(rule, nodes, tokens)?,
            Rule::Node(n) => nodes.extend(self.kinds_of(&self.g[*n].name).iter().cloned()),
            Rule::Token(t) => tokens.add(token_literal(&self.g[*t].name)?.0),
            Rule::Seq(rs) | Rule::Alt(rs) => {
                for r in rs {
                    self.allowed(r, nodes, tokens)?;
                }
            }
            Rule::Opt(r) | Rule::Rep(r) => self.allowed(r, nodes, tokens)?,
        }
        Ok(())
    }

    /// Refuses a label under `*`, a label used twice in one rule, and a label that is not a
    /// plain accessor name (a Rust keyword, or an `AstNode`/derived method).
    fn check_labels(&self, node: &str, r: &Rule) -> Result<()> {
        fn walk(r: &Rule, in_rep: bool, node: &str, seen: &mut BTreeSet<String>) -> Result<()> {
            match r {
                Rule::Labeled { label, rule } => {
                    ensure!(!in_rep, "{node}: label `{label}:` under a repetition");
                    ensure!(
                        seen.insert(label.clone()),
                        "{node}: label `{label}:` used twice"
                    );
                    ensure!(
                        label
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                            && !RUST_KEYWORDS.contains(&label.as_str())
                            && !RESERVED_METHODS.contains(&label.as_str()),
                        "{node}: label `{label}` is not a plain snake_case accessor name"
                    );
                    walk(rule, in_rep, node, seen)
                }
                Rule::Node(_) | Rule::Token(_) => Ok(()),
                Rule::Seq(rs) | Rule::Alt(rs) => {
                    for r in rs {
                        walk(r, in_rep, node, seen)?;
                    }
                    Ok(())
                }
                Rule::Opt(r) => walk(r, in_rep, node, seen),
                Rule::Rep(r) => walk(r, true, node, seen),
            }
        }
        walk(r, false, node, &mut BTreeSet::new())
    }

    /// The fields of a node rule, in document order.
    fn fields(&self, node: &str, r: &Rule) -> Result<(Vec<Field>, Vec<String>)> {
        let mut occs = Vec::new();
        self.occs(r, true, &mut occs)?;
        let counts = self.counts(r)?;
        let mut fields: Vec<Field> = Vec::new();
        let mut ambiguous: Vec<String> = Vec::new();
        self.walk_fields(node, r, &occs, &counts, &mut fields, &mut ambiguous)?;
        // Every method name once.
        let mut seen = BTreeSet::new();
        for f in &fields {
            ensure!(
                seen.insert(f.method().to_string()),
                "{node}: two accessors named `{}`",
                f.method()
            );
        }
        Ok((fields, ambiguous))
    }

    fn push_field(&self, node: &str, fields: &mut Vec<Field>, f: Field) -> Result<()> {
        match fields.iter().find(|x| x.method() == f.method()) {
            None => fields.push(f),
            Some(x) if *x == f => {}
            Some(_) => bail!("{node}: two different accessors named `{}`", f.method()),
        }
        Ok(())
    }

    fn walk_fields(
        &self,
        node: &str,
        r: &Rule,
        occs: &[Occ],
        counts: &BTreeMap<String, (usize, bool)>,
        fields: &mut Vec<Field>,
        ambiguous: &mut Vec<String>,
    ) -> Result<()> {
        match r {
            Rule::Labeled { label, rule } => match label_shape(self.g, label, rule)? {
                LabelShape::Node { ty, .. } => {
                    let index = self.label_index(node, label, &ty, occs)?;
                    self.push_field(
                        node,
                        fields,
                        Field::Nth {
                            method: label.clone(),
                            ty,
                            index,
                        },
                    )?;
                }
                LabelShape::Tokens(tokens) => {
                    let mut m = Matcher::default();
                    for t in &tokens {
                        m.add(token_literal(t)?.0);
                    }
                    self.push_field(
                        node,
                        fields,
                        Field::Token {
                            method: label.clone(),
                            m,
                        },
                    )?;
                }
                LabelShape::Mixed { tokens, tys, inner } => {
                    let mut m = Matcher::default();
                    for t in &tokens {
                        m.add(token_literal(t)?.0);
                    }
                    self.push_field(
                        node,
                        fields,
                        Field::Element {
                            method: label.clone(),
                            m,
                            tys,
                        },
                    )?;
                    self.walk_fields(node, inner, occs, counts, fields, ambiguous)?;
                }
            },
            Rule::Node(n) => {
                let ty = self.g[*n].name.clone();
                let (count, many) = counts[&ty];
                let field = if count == 1 && !many {
                    // A single accessor answers the first child castable to the type: refuse it
                    // when another child could cast to it too.
                    let clash = occs
                        .iter()
                        .any(|o| (o.ty != ty || o.label.is_some()) && self.overlaps(&o.ty, &ty));
                    if clash {
                        let m = snake(&ty);
                        if !ambiguous.contains(&m) {
                            ambiguous.push(m);
                        }
                        return Ok(());
                    }
                    Field::Child {
                        method: snake(&ty),
                        ty,
                    }
                } else {
                    Field::Children {
                        method: plural(&snake(&ty)),
                        ty,
                    }
                };
                self.push_field(node, fields, field)?;
            }
            Rule::Token(t) => {
                let (m, method) = token_literal(&self.g[*t].name)?;
                self.push_field(node, fields, Field::Token { method, m })?;
            }
            Rule::Seq(rs) | Rule::Alt(rs) => {
                for r in rs {
                    self.walk_fields(node, r, occs, counts, fields, ambiguous)?;
                }
            }
            Rule::Opt(r) | Rule::Rep(r) => {
                self.walk_fields(node, r, occs, counts, fields, ambiguous)?;
            }
        }
        Ok(())
    }

    /// The position of a labelled node among the direct children castable to its type.
    fn label_index(&self, node: &str, label: &str, ty: &str, occs: &[Occ]) -> Result<usize> {
        let at = occs
            .iter()
            .position(|o| o.label.as_deref() == Some(label))
            .ok_or_else(|| anyhow!("{node}: label `{label}` not found"))?;
        let me = &occs[at];
        let mut index = 0;
        for o in &occs[..at] {
            if !self.overlaps(&o.ty, ty) {
                continue;
            }
            ensure!(
                o.certain && self.kinds_of(&o.ty).is_subset(self.kinds_of(ty)),
                "{node}: the position of `{label}:{ty}` is not fixed (a `{}` before it is \
                 optional, repeated or only partly a `{ty}`)",
                o.ty
            );
            index += 1;
        }
        if !me.certain {
            ensure!(
                !occs[at + 1..].iter().any(|o| self.overlaps(&o.ty, ty)),
                "{node}: the optional `{label}:{ty}` is followed by another child castable to \
                 `{ty}`, so a missing `{label}` would read the later one"
            );
        }
        Ok(index)
    }
}

/// Reads the grammar files into the model.
fn model(files: &[GrammarFile]) -> Result<Model> {
    let g = parse_all(files)?;
    let defs = scan_defs(files)?;

    // Every defined node once, and the scan agrees with ungrammar.
    let by_name: BTreeMap<String, ungrammar::Node> =
        g.iter().map(|n| (g[n].name.clone(), n)).collect();
    let scanned: BTreeSet<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    ensure!(
        scanned.len() == defs.len(),
        "a rule is defined twice: {:?}",
        defs.iter().map(|d| &d.name).collect::<Vec<_>>()
    );
    let parsed: BTreeSet<&str> = by_name.keys().map(String::as_str).collect();
    ensure!(
        scanned == parsed,
        "the rule heads read line by line differ from ungrammar's rules: {:?} vs {:?}",
        scanned.symmetric_difference(&parsed).collect::<Vec<_>>(),
        ""
    );
    for t in g.tokens() {
        token_literal(&g[t].name)?;
    }

    // Enums: an alternation of rules only.
    let is_enum = |n: ungrammar::Node| match &g[n].rule {
        Rule::Alt(alts) => alts.iter().all(|a| matches!(a, Rule::Node(_))),
        _ => false,
    };

    let token_kinds: BTreeSet<&str> = TOKENS.iter().map(|t| t.kind).collect();
    let ahead: BTreeSet<&str> = DECLARED_AHEAD.iter().copied().collect();
    let mut kind_name: BTreeMap<String, String> = BTreeMap::new();
    for d in &defs {
        let k = upper_snake(&d.name);
        ensure!(
            camel(&k) == d.name,
            "rule `{}` does not round-trip through its kind name `{k}`",
            d.name
        );
        for m in [snake(&d.name), plural(&snake(&d.name))] {
            ensure!(
                !RUST_KEYWORDS.contains(&m.as_str()) && !RESERVED_METHODS.contains(&m.as_str()),
                "rule `{}` would make the accessor `{m}` (a Rust keyword or an `AstNode` method)",
                d.name
            );
        }
        ensure!(
            !token_kinds.contains(k.as_str()) && k != "ERROR",
            "rule `{}` takes the token or error kind `{k}`",
            d.name
        );
        if d.file == 0 {
            ensure!(
                !ahead.contains(k.as_str()),
                "`{}` is declared ahead for a dialect fragment; core.ungram may not define it",
                d.name
            );
        }
        if is_enum(by_name[&d.name]) {
            ensure!(
                !ahead.contains(k.as_str()),
                "`{}` is declared ahead as a statement node; it cannot be a typed enum",
                d.name
            );
        }
        kind_name.insert(d.name.clone(), k);
    }

    // Kind sets, enums resolved recursively (a cycle is an error).
    fn resolve(
        g: &Grammar,
        name: &str,
        by_name: &BTreeMap<String, ungrammar::Node>,
        kind_name: &BTreeMap<String, String>,
        is_enum: &dyn Fn(ungrammar::Node) -> bool,
        out: &mut BTreeMap<String, BTreeSet<String>>,
        stack: &mut Vec<String>,
    ) -> Result<()> {
        if out.contains_key(name) {
            return Ok(());
        }
        ensure!(
            !stack.iter().any(|s| s == name),
            "typed enums form a cycle: {stack:?}"
        );
        let n = by_name[name];
        let mut set = BTreeSet::new();
        if is_enum(n) {
            stack.push(name.to_string());
            if let Rule::Alt(alts) = &g[n].rule {
                for a in alts {
                    if let Rule::Node(m) = a {
                        let member = g[*m].name.clone();
                        resolve(g, &member, by_name, kind_name, is_enum, out, stack)?;
                        let ms = &out[&member];
                        ensure!(
                            set.is_disjoint(ms),
                            "typed enum `{name}`: `{member}` overlaps an earlier member"
                        );
                        set.extend(ms.iter().cloned());
                    }
                }
            }
            stack.pop();
        } else {
            set.insert(kind_name[name].clone());
        }
        out.insert(name.to_string(), set);
        Ok(())
    }
    let mut kinds: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for d in &defs {
        resolve(
            &g,
            &d.name,
            &by_name,
            &kind_name,
            &is_enum,
            &mut kinds,
            &mut Vec::new(),
        )?;
    }

    let lw = Lowering {
        g: &g,
        kinds: &kinds,
        kind_name: &kind_name,
    };

    let mut core_nodes = Vec::new();
    let mut fragment_nodes = Vec::new();
    let mut ahead_defined: BTreeMap<String, NodeModel> = BTreeMap::new();
    let mut enums = Vec::new();
    for d in &defs {
        let n = by_name[&d.name];
        if is_enum(n) {
            let Rule::Alt(alts) = &g[n].rule else {
                unreachable!("is_enum checked the shape")
            };
            let mut variants: Vec<(String, String)> = Vec::new();
            for a in alts {
                if let Rule::Node(m) = a {
                    let ty = g[*m].name.clone();
                    let v = ty
                        .strip_suffix(&d.name)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&ty)
                        .to_string();
                    ensure!(
                        !variants.iter().any(|(x, _)| *x == v),
                        "typed enum `{}`: two variants named `{v}`",
                        d.name
                    );
                    variants.push((v, ty));
                }
            }
            enums.push(EnumModel {
                name: d.name.clone(),
                category: kind_name[&d.name].clone(),
                file: files[d.file].name.clone(),
                doc: d.doc.clone(),
                variants,
            });
            continue;
        }
        lw.check_labels(&d.name, &g[n].rule)?;
        let (fields, ambiguous) = lw.fields(&d.name, &g[n].rule)?;
        let mut allowed_nodes = BTreeSet::new();
        let mut allowed_tokens = Matcher::default();
        lw.allowed(&g[n].rule, &mut allowed_nodes, &mut allowed_tokens)?;
        let m = NodeModel {
            allowed: Some((allowed_nodes, allowed_tokens)),
            name: d.name.clone(),
            kind: kind_name[&d.name].clone(),
            file: Some(files[d.file].name.clone()),
            doc: d.doc.clone(),
            fields,
            ambiguous,
            required: lw.required(&g[n].rule),
            alternatives: Some(lw.alternatives(&d.name, &g[n].rule)?),
        };
        if d.file == 0 {
            core_nodes.push(m);
        } else if ahead.contains(m.kind.as_str()) {
            ahead_defined.insert(m.kind.clone(), m);
        } else {
            fragment_nodes.push(m);
        }
    }

    let mut nodes = core_nodes;
    for k in DECLARED_AHEAD {
        nodes.push(ahead_defined.remove(k).unwrap_or_else(|| NodeModel {
            name: camel(k),
            kind: k.to_string(),
            file: None,
            doc: Vec::new(),
            fields: Vec::new(),
            ambiguous: Vec::new(),
            required: Vec::new(),
            alternatives: None,
            allowed: None,
        }));
    }
    nodes.extend(fragment_nodes);

    // Category names never collide with node names (both are `SyntaxKind` variants).
    let node_kinds: BTreeSet<&str> = nodes.iter().map(|n| n.kind.as_str()).collect();
    for e in &enums {
        ensure!(
            !node_kinds.contains(e.category.as_str()),
            "category `{}` collides with a node kind",
            e.category
        );
    }
    let total = TOKENS.len() + 1 + nodes.len() + enums.len();
    ensure!(
        u16::try_from(total).is_ok(),
        "{total} kinds do not fit the u16 repr"
    );
    Ok(Model { nodes, enums })
}

// ---------------------------------------------------------------- output

fn header(digest: &str, what: &str) -> String {
    format!(
        "{digest}\n\
         //! {what}\n\
         //!\n\
         //! Generated by `cargo xtask gen-syntax` from `crates/sql/sql-parser/grammar/*.ungram`\n\
         //! (M5 Task 3). Do not edit: change the grammar or the generator and run it again. CI\n\
         //! fails when this file is stale (`gen-syntax --check`, and `sql-syntax`'s\n\
         //! `generated_code_is_fresh` compares the digest on the first line with the grammar).\n"
    )
}

fn doc_lines(o: &mut String, indent: &str, lines: &[String]) {
    for l in lines {
        if l.is_empty() {
            let _ = writeln!(o, "{indent}///");
        } else {
            let _ = writeln!(o, "{indent}/// {l}");
        }
    }
}

fn gen_kinds(m: &Model, digest: &str) -> String {
    let mut o = header(
        digest,
        "`SyntaxKind`: the token kinds, `ERROR`, the node kinds of the grammar and the \
         categories of its typed enums.",
    );
    o.push('\n');
    o.push_str(
        "/// A token or node kind. Token kinds come first and fit a 256-wide `TokenSet` \
         (alg/11 :116);\n\
         /// node kinds follow; the category kinds of the typed enums come last and never \
         appear in a tree.\n\
         #[allow(non_camel_case_types, clippy::upper_case_acronyms)]\n\
         #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]\n\
         #[repr(u16)]\n\
         #[non_exhaustive]\n\
         pub enum SyntaxKind {\n    // ---- tokens\n",
    );
    for t in &TOKENS {
        match (t.lexer, t.doc) {
            (Some(l), _) => {
                let _ = writeln!(o, "    /// `sql_lexer::TokenKind::{l}`.");
            }
            (None, d) => {
                let _ = writeln!(o, "    /// {d}");
            }
        }
        let _ = writeln!(o, "    {},", t.kind);
    }
    o.push_str(
        "    // ---- nodes\n    /// A region the parser could not read (recovery; Strict rejects \
         it).\n    ERROR,\n",
    );
    let mut section = "";
    for n in &m.nodes {
        let this = match (&n.file, DECLARED_AHEAD.contains(&n.kind.as_str())) {
            (_, true) => "ahead",
            (Some(f), false) if f == "core.ungram" => "core",
            _ => "fragment",
        };
        if this != section {
            section = this;
            match this {
                "ahead" => o.push_str(
                    "    // ---- statement nodes declared ahead for the dialect fragments \
                     (Tasks 13-17)\n",
                ),
                "fragment" => o.push_str("    // ---- dialect fragment nodes\n"),
                _ => {}
            }
        }
        match &n.file {
            Some(f) => {
                let _ = writeln!(o, "    /// Rule `{}` (`{f}`).", n.name);
            }
            None => {
                let _ = writeln!(
                    o,
                    "    /// Declared ahead; no fragment defines `{}` yet.",
                    n.name
                );
            }
        }
        let _ = writeln!(o, "    {},", n.kind);
    }
    o.push_str("    // ---- categories (typed enums; never a tree kind)\n");
    for e in &m.enums {
        let _ = writeln!(
            o,
            "    /// Any member of the typed enum `ast::{}` (`{}`).",
            e.name, e.file
        );
        let _ = writeln!(o, "    {},", e.category);
    }
    o.push_str(
        "}\n\nuse crate::required::{AllowedChildren, Req, TokenReq};\nuse SyntaxKind::*;\n\nimpl SyntaxKind {\n",
    );
    o.push_str(
        "    /// The last token kind; every kind after it is a node kind or a category.\n    \
         pub const LAST_TOKEN: SyntaxKind = IDENT;\n\n",
    );
    let first_cat = m
        .enums
        .first()
        .map(|e| e.category.clone())
        .unwrap_or_default();
    let _ = writeln!(
        o,
        "    /// The first category kind; it and every kind after it are categories.\n    \
         pub const FIRST_CATEGORY: SyntaxKind = {first_cat};\n"
    );
    let all: Vec<String> = TOKENS
        .iter()
        .map(|t| t.kind.to_string())
        .chain(["ERROR".to_string()])
        .chain(m.nodes.iter().map(|n| n.kind.clone()))
        .chain(m.enums.iter().map(|e| e.category.clone()))
        .collect();
    let _ = writeln!(
        o,
        "    /// Every kind, in `repr` order (`ALL[k as usize] == k`).\n    \
         pub const ALL: [SyntaxKind; {}] = [{}];\n",
        all.len(),
        all.join(", ")
    );
    let _ = writeln!(
        o,
        "    /// The statement nodes declared ahead of their fragment rules (Tasks 13-17).\n    \
         pub const DECLARED_AHEAD: [SyntaxKind; {}] = [{}];\n",
        DECLARED_AHEAD.len(),
        DECLARED_AHEAD.join(", ")
    );
    let cats: Vec<&str> = m.enums.iter().map(|e| e.category.as_str()).collect();
    let _ = writeln!(
        o,
        "    /// The category kinds, one per typed enum.\n    \
         pub const CATEGORIES: [SyntaxKind; {}] = [{}];\n",
        cats.len(),
        cats.join(", ")
    );
    o.push_str(
        "    /// The kind whose `repr` is `raw`, if any.\n    \
         pub fn from_raw(raw: u16) -> Option<SyntaxKind> {\n        \
         Self::ALL.get(usize::from(raw)).copied()\n    }\n\n",
    );
    o.push_str(
        "    /// The token kind of a lexer token.\n    \
         pub fn from_token(k: sql_lexer::TokenKind) -> Option<SyntaxKind> {\n        \
         use sql_lexer::TokenKind as T;\n        Some(match k {\n",
    );
    for t in &TOKENS {
        if let Some(l) = t.lexer {
            let _ = writeln!(o, "            T::{l} => {},", t.kind);
        }
    }
    o.push_str(
        "            #[allow(unreachable_patterns)]\n            _ => return None,\n        \
         })\n    }\n\n",
    );
    o.push_str(
        "    /// The direct children every reading of this node kind's rule requires (node \
         kinds and\n    /// categories), in order, a kind repeated as often as it is \
         required. Empty for tokens,\n    /// `ERROR`, the categories and the statements \
         declared ahead without a rule.\n    \
         pub fn required_children(self) -> &'static [SyntaxKind] {\n        match self {\n",
    );
    for n in &m.nodes {
        if !n.required.is_empty() {
            let _ = writeln!(o, "            {} => &[{}],", n.kind, n.required.join(", "));
        }
    }
    o.push_str("            _ => &[],\n        }\n    }\n\n");
    // The placeholders this grammar has (a test grammar may lack some).
    let placeholders: Vec<&str> = PLACEHOLDERS
        .iter()
        .copied()
        .filter(|p| m.nodes.iter().any(|n| n.kind == *p))
        .collect();
    let body = if placeholders.is_empty() {
        "false".to_string()
    } else {
        format!("matches!(self, {})", placeholders.join(" | "))
    };
    let _ = writeln!(
        o,
        "    /// Whether this is a placeholder node kind: the tolerant parser keeps one where \
         something\n    /// was missing or unknown, and it never satisfies a requirement.\n    \
         pub fn is_placeholder(self) -> bool {{\n        {body}\n    }}\n"
    );
    o.push_str(
        "    /// Every reading of this node kind's rule as an ordered list of required elements \
         (node\n    /// kinds, categories and token sets, keywords included). A node meets its \
         rule when one\n    /// alternative is an ordered subsequence of its direct children \
         (`crate::meets_requirements`).\n    /// Empty for tokens, `ERROR`, the categories and \
         the statements declared ahead without a\n    /// rule.\n    \
         pub fn required_alternatives(self) -> &'static [&'static [Req]] {\n        \
         match self {\n",
    );
    for n in &m.nodes {
        if let Some(alts) = &n.alternatives {
            let alts: Vec<String> = alts
                .iter()
                .map(|a| {
                    let reqs: Vec<String> = a
                        .iter()
                        .map(|r| match r {
                            ReqG::Node(k) => format!("Req::Node({k})"),
                            ReqG::Token(m) => format!("Req::Token({})", m.literal()),
                        })
                        .collect();
                    format!("&[{}]", reqs.join(", "))
                })
                .collect();
            let _ = writeln!(o, "            {} => &[{}],", n.kind, alts.join(", "));
        }
    }
    o.push_str("            _ => &[],\n        }\n    }\n\n");
    // ## m5-t04b (carry M-c): the closed sets.
    o.push_str(
        "    /// The closed set of direct children this node kind's rule allows (node kinds, \
         typed\n    /// enums flattened, and one token set over every token literal of the \
         rule): a node with\n    /// any other non-trivia child is not its rule's \
         (`crate::children_allowed`). `None` for\n    /// tokens, `ERROR`, the categories and \
         the statements declared ahead without a rule.\n    \
         pub fn allowed_children(self) -> Option<AllowedChildren> {\n        \
         match self {\n",
    );
    for n in &m.nodes {
        if let Some((nodes, tokens)) = &n.allowed {
            let nodes: Vec<&str> = nodes.iter().map(String::as_str).collect();
            let _ = writeln!(
                o,
                "            {} => Some(AllowedChildren {{ nodes: &[{}], tokens: {} }}),",
                n.kind,
                nodes.join(", "),
                tokens.literal()
            );
        }
    }
    o.push_str("            _ => None,\n        }\n    }\n\n");
    o.push_str(
        "    /// The node kinds a category covers (its typed enum's members, nested enums \
         flattened);\n    /// empty for any other kind.\n    \
         pub fn category_members(self) -> &'static [SyntaxKind] {\n        match self {\n",
    );
    // Members flattened, in declaration order.
    let enum_by_name: BTreeMap<&str, &EnumModel> =
        m.enums.iter().map(|e| (e.name.as_str(), e)).collect();
    let node_kind_by_name: BTreeMap<&str, &str> = m
        .nodes
        .iter()
        .map(|n| (n.name.as_str(), n.kind.as_str()))
        .collect();
    fn flatten<'a>(
        e: &'a EnumModel,
        enums: &BTreeMap<&str, &'a EnumModel>,
        nodes: &BTreeMap<&str, &'a str>,
        out: &mut Vec<&'a str>,
    ) {
        for (_, ty) in &e.variants {
            match enums.get(ty.as_str()) {
                Some(inner) => flatten(inner, enums, nodes, out),
                None => out.push(nodes[ty.as_str()]),
            }
        }
    }
    for e in &m.enums {
        let mut members = Vec::new();
        flatten(e, &enum_by_name, &node_kind_by_name, &mut members);
        let _ = writeln!(
            o,
            "            {} => &[{}],",
            e.category,
            members.join(", ")
        );
    }
    o.push_str("            _ => &[],\n        }\n    }\n}\n");
    o
}

fn gen_nodes(m: &Model, digest: &str) -> String {
    let mut o = header(
        digest,
        "The typed AST: one struct per node kind, one enum per typed-enum rule, and their \
         accessors.",
    );
    o.push('\n');
    o.push_str(
        "#![allow(clippy::all)]\n\n\
         #[allow(unused_imports)]\n\
         use crate::ast::{AstChildren, AstNode, EnumInfo, NodeInfo, support};\n\
         #[allow(unused_imports)]\n\
         use crate::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};\n\n",
    );
    for n in &m.nodes {
        if n.doc.is_empty() {
            match &n.file {
                Some(f) => {
                    let _ = writeln!(o, "/// Rule `{}` (`{f}`).", n.name);
                }
                None => {
                    let _ = writeln!(
                        o,
                        "/// `{}`: declared ahead for a dialect fragment (Tasks 13-17); no \
                         rule, no accessors yet.",
                        n.kind
                    );
                }
            }
        } else {
            doc_lines(&mut o, "", &n.doc);
            if let Some(f) = &n.file {
                let _ = writeln!(o, "///\n/// Rule `{}` (`{f}`).", n.name);
            }
        }
        if !n.ambiguous.is_empty() {
            let _ = writeln!(
                o,
                "///\n/// Not generated (another child could answer it; a wrapper node \
                 in the grammar fixes it): {}.",
                n.ambiguous
                    .iter()
                    .map(|a| format!("`{a}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        let _ = writeln!(
            o,
            "#[derive(Debug, Clone, PartialEq, Eq, Hash)]\n\
             pub struct {name} {{\n    pub(crate) syntax: SyntaxNode,\n}}\n\n\
             impl AstNode for {name} {{\n    \
             fn can_cast(kind: SyntaxKind) -> bool {{\n        kind == SyntaxKind::{kind}\n    }}\n    \
             fn cast(syntax: SyntaxNode) -> Option<Self> {{\n        \
             Self::can_cast(syntax.kind()).then_some({name} {{ syntax }})\n    }}\n    \
             fn syntax(&self) -> &SyntaxNode {{\n        &self.syntax\n    }}\n}}\n",
            name = n.name,
            kind = n.kind
        );
        if n.fields.is_empty() {
            continue;
        }
        let _ = writeln!(o, "impl {} {{", n.name);
        for f in &n.fields {
            match f {
                Field::Child { method, ty } => {
                    let _ = writeln!(
                        o,
                        "    pub fn {method}(&self) -> Option<{ty}> {{\n        \
                         support::child(&self.syntax)\n    }}"
                    );
                }
                Field::Children { method, ty } => {
                    let _ = writeln!(
                        o,
                        "    pub fn {method}(&self) -> AstChildren<{ty}> {{\n        \
                         support::children(&self.syntax)\n    }}"
                    );
                }
                Field::Nth { method, ty, index } => {
                    let _ = writeln!(
                        o,
                        "    pub fn {method}(&self) -> Option<{ty}> {{\n        \
                         support::nth_child(&self.syntax, {index})\n    }}"
                    );
                }
                Field::Token { method, m } => {
                    let _ = writeln!(
                        o,
                        "    pub fn {method}(&self) -> Option<SyntaxToken> {{\n        \
                         support::token(&self.syntax, {})\n    }}",
                        m.args()
                    );
                }
                Field::Element { method, m, tys } => {
                    let casts: Vec<String> = tys
                        .iter()
                        .map(|t| format!("<{t} as AstNode>::can_cast"))
                        .collect();
                    let _ = writeln!(
                        o,
                        "    pub fn {method}(&self) -> Option<SyntaxElement> {{\n        \
                         support::element(&self.syntax, {}, &[{}])\n    }}",
                        m.args(),
                        casts.join(", ")
                    );
                }
            }
        }
        o.push_str("}\n\n");
    }

    let enum_names: BTreeSet<&str> = m.enums.iter().map(|e| e.name.as_str()).collect();
    let node_kind: BTreeMap<&str, &str> = m
        .nodes
        .iter()
        .map(|n| (n.name.as_str(), n.kind.as_str()))
        .collect();
    for e in &m.enums {
        doc_lines(&mut o, "", &e.doc);
        if !e.doc.is_empty() {
            o.push_str("///\n");
        }
        let _ = writeln!(
            o,
            "/// Typed enum `{}` (`{}`); its category kind is `SyntaxKind::{}`.",
            e.name, e.file, e.category
        );
        let _ = writeln!(
            o,
            "#[derive(Debug, Clone, PartialEq, Eq, Hash)]\npub enum {} {{",
            e.name
        );
        for (v, ty) in &e.variants {
            let _ = writeln!(o, "    {v}({ty}),");
        }
        o.push_str("}\n\n");
        let direct: Vec<&str> = e
            .variants
            .iter()
            .filter(|(_, ty)| !enum_names.contains(ty.as_str()))
            .map(|(_, ty)| node_kind[ty.as_str()])
            .collect();
        let nested: Vec<(&str, &str)> = e
            .variants
            .iter()
            .filter(|(_, ty)| enum_names.contains(ty.as_str()))
            .map(|(v, ty)| (v.as_str(), ty.as_str()))
            .collect();
        let mut can_cast: Vec<String> = Vec::new();
        if !direct.is_empty() {
            let pats: Vec<String> = direct.iter().map(|k| format!("SyntaxKind::{k}")).collect();
            can_cast.push(format!("matches!(kind, {})", pats.join(" | ")));
        }
        for (_, ty) in &nested {
            can_cast.push(format!("{ty}::can_cast(kind)"));
        }
        let _ = writeln!(
            o,
            "impl AstNode for {name} {{\n    fn can_cast(kind: SyntaxKind) -> bool {{\n        \
             {cc}\n    }}\n    fn cast(syntax: SyntaxNode) -> Option<Self> {{\n        \
             let res = match syntax.kind() {{",
            name = e.name,
            cc = can_cast.join(" || ")
        );
        for (v, ty) in &e.variants {
            if let Some(k) = node_kind.get(ty.as_str())
                && !enum_names.contains(ty.as_str())
            {
                let _ = writeln!(
                    o,
                    "            SyntaxKind::{k} => {name}::{v}({ty} {{ syntax }}),",
                    name = e.name
                );
            }
        }
        o.push_str("            _ => {\n");
        for (v, ty) in &nested {
            let _ = writeln!(
                o,
                "                if {ty}::can_cast(syntax.kind()) {{\n                    \
                 return {ty}::cast(syntax).map({name}::{v});\n                }}",
                name = e.name
            );
        }
        o.push_str(
            "                return None;\n            }\n        };\n        Some(res)\n    }\n",
        );
        let _ = writeln!(
            o,
            "    fn syntax(&self) -> &SyntaxNode {{\n        match self {{"
        );
        for (v, _) in &e.variants {
            let _ = writeln!(o, "            {}::{v}(it) => it.syntax(),", e.name);
        }
        o.push_str("        }\n    }\n}\n\n");
    }

    o.push_str("/// Every typed node, in kind order.\npub const NODES: &[NodeInfo] = &[\n");
    for n in &m.nodes {
        let _ = writeln!(
            o,
            "    NodeInfo {{ name: {:?}, kind: SyntaxKind::{}, can_cast: <{} as AstNode>::can_cast }},",
            n.name, n.kind, n.name
        );
    }
    o.push_str(
        "];\n\n/// Every typed enum, in grammar order.\npub const ENUMS: &[EnumInfo] = &[\n",
    );
    for e in &m.enums {
        let _ = writeln!(
            o,
            "    EnumInfo {{ name: {:?}, category: SyntaxKind::{}, can_cast: <{} as AstNode>::can_cast }},",
            e.name, e.category, e.name
        );
    }
    o.push_str("];\n");
    o
}

fn gen_visit(m: &Model, digest: &str) -> String {
    let mut o = header(
        digest,
        "The own-tree visitors (R-M5-32): `Visit` with walk-through defaults (resolve, lint, \
         IDE)\n//! and `VisitExhaustive` with no default bodies (the classifier's own-tree walk, \
         Task 23).",
    );
    o.push_str(
        "//!\n\
         //! Both are driven by an iterative pre-order walk ([`walk`], [`walk_exhaustive`]): no \
         frame per\n\
         //! tree level, so a 100,000-deep `a + a + …` chain cannot overflow the walker's stack. \
         Each\n\
         //! node is entered (its kind's method; [`Walk::Skip`] skips its subtree) and then left \
         (`leave`,\n\
         //! also after a skip). A node whose kind is not a node kind (`ERROR`, or a token or \
         category\n\
         //! kind used as a node by a foreign tree) goes to `visit_error`: an exhaustive \
         visitor treats\n\
         //! it as unknown (fail closed).\n\n\
         use rowan::WalkEvent;\n\n\
         use crate::ast;\nuse crate::{SyntaxKind, SyntaxNode};\n\n\
         /// What the walk does after entering a node.\n\
         #[derive(Debug, Clone, Copy, PartialEq, Eq)]\n\
         pub enum Walk {\n    /// Visit the node's children.\n    Children,\n    \
         /// Skip the node's subtree (the node is still left).\n    Skip,\n}\n\n",
    );

    let methods: Vec<(String, String)> = m
        .nodes
        .iter()
        .map(|n| {
            (
                format!("visit_{}", n.kind.to_ascii_lowercase()),
                format!("ast::{}", n.name),
            )
        })
        .collect();

    // Visit.
    o.push_str(
        "/// A visitor with walk-through defaults: every method answers [`Walk::Children`] \
         unless\n/// overridden. Run it with [`walk`].\npub trait Visit {\n    \
         /// Entered for every node; the default dispatches to the node kind's method.\n    \
         fn visit_node(&mut self, node: &SyntaxNode) -> Walk {\n        dispatch(self, node)\n    }\n\n    \
         /// Left for every entered node, after its subtree (or right after a skip).\n    \
         fn leave(&mut self, node: &SyntaxNode) {\n        let _ = node;\n    }\n\n    \
         /// `ERROR` (and any kind that is not a node kind).\n    \
         fn visit_error(&mut self, node: &SyntaxNode) -> Walk {\n        let _ = node;\n        \
         Walk::Children\n    }\n",
    );
    for (method, ty) in &methods {
        let _ = writeln!(
            o,
            "\n    fn {method}(&mut self, node: &{ty}) -> Walk {{\n        let _ = node;\n        \
             Walk::Children\n    }}"
        );
    }
    o.push_str("}\n\n");
    o.push_str(
        "/// Calls `node`'s kind's method of `v` (the default [`Visit::visit_node`]).\n\
         pub fn dispatch<V: Visit + ?Sized>(v: &mut V, node: &SyntaxNode) -> Walk {\n    \
         use SyntaxKind as K;\n    match node.kind() {\n",
    );
    for (n, (method, ty)) in m.nodes.iter().zip(&methods) {
        let _ = writeln!(
            o,
            "        K::{} => v.{method}(&{ty} {{ syntax: node.clone() }}),",
            n.kind
        );
    }
    o.push_str("        _ => v.visit_error(node),\n    }\n}\n\n");
    o.push_str(
        "/// Walks the subtree of `root` (`root` included) with `v`, iteratively.\n\
         pub fn walk<V: Visit + ?Sized>(v: &mut V, root: &SyntaxNode) {\n    \
         let mut events = root.preorder();\n    while let Some(event) = events.next() {\n        \
         match event {\n            WalkEvent::Enter(node) => {\n                \
         if v.visit_node(&node) == Walk::Skip {\n                    events.skip_subtree();\n                }\n            }\n            \
         WalkEvent::Leave(node) => v.leave(&node),\n        }\n    }\n}\n\n",
    );

    // VisitExhaustive.
    o.push_str(
        "/// A visitor with **no** default bodies (R-M5-32, the CVE lesson): an implementer \
         handles every\n/// node kind and `leave`, and a node kind added to the grammar breaks \
         its build until it is\n/// handled. Run it with [`walk_exhaustive`].\n\
         pub trait VisitExhaustive {\n    \
         /// Left for every entered node, after its subtree (or right after a skip).\n    \
         fn leave(&mut self, node: &SyntaxNode);\n\n    \
         /// `ERROR` (and any kind that is not a node kind): unknown, so fail closed.\n    \
         fn visit_error(&mut self, node: &SyntaxNode) -> Walk;\n",
    );
    for (method, ty) in &methods {
        let _ = writeln!(o, "\n    fn {method}(&mut self, node: &{ty}) -> Walk;");
    }
    o.push_str("}\n\n");
    o.push_str(
        "/// Calls `node`'s kind's method of `v`.\n\
         pub fn dispatch_exhaustive<V: VisitExhaustive + ?Sized>(v: &mut V, node: &SyntaxNode) -> Walk {\n    \
         use SyntaxKind as K;\n    match node.kind() {\n",
    );
    for (n, (method, ty)) in m.nodes.iter().zip(&methods) {
        let _ = writeln!(
            o,
            "        K::{} => v.{method}(&{ty} {{ syntax: node.clone() }}),",
            n.kind
        );
    }
    o.push_str("        _ => v.visit_error(node),\n    }\n}\n\n");
    o.push_str(
        "/// Walks the subtree of `root` (`root` included) with `v`, iteratively.\n\
         pub fn walk_exhaustive<V: VisitExhaustive + ?Sized>(v: &mut V, root: &SyntaxNode) {\n    \
         let mut events = root.preorder();\n    while let Some(event) = events.next() {\n        \
         match event {\n            WalkEvent::Enter(node) => {\n                \
         if dispatch_exhaustive(v, &node) == Walk::Skip {\n                    events.skip_subtree();\n                }\n            }\n            \
         WalkEvent::Leave(node) => v.leave(&node),\n        }\n    }\n}\n",
    );
    o
}

fn gen_visit_list(m: &Model, digest: &str) -> String {
    let mut o = header(
        digest,
        "Every node kind's visitor method, as one macro: **for tests only**.",
    );
    o.push_str(
        "//!\n\
         //! `sql-syntax`'s `visit.rs` test `include!`s this file to implement `VisitExhaustive` \
         with one\n\
         //! uniform body and drive `walk_exhaustive`. The library never includes it: a uniform \
         impl would\n\
         //! give an exhaustive visitor default bodies through the back door (R-M5-32).\n\n\
         macro_rules! for_each_node_kind {\n    ($m:ident) => {\n        $m! {\n",
    );
    for n in &m.nodes {
        let _ = writeln!(
            o,
            "            ({}, {}, {}),",
            format_args!("visit_{}", n.kind.to_ascii_lowercase()),
            n.name,
            n.kind
        );
    }
    o.push_str("        }\n    };\n}\n");
    // `include!`d inside a module: plain comments, no inner doc comments.
    o.replace("//!", "//")
}

fn rustfmt(src: &str) -> Result<String> {
    let mut child = Command::new("rustfmt")
        .args(["--edition", "2024"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("spawning rustfmt")?;
    child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("no rustfmt stdin"))?
        .write_all(src.as_bytes())?;
    let out = child.wait_with_output()?;
    ensure!(
        out.status.success(),
        "rustfmt failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?)
}

/// The three generated files, `(name, text)`, before `rustfmt`.
fn generate_raw(files: &[GrammarFile]) -> Result<Vec<(&'static str, String)>> {
    let m = model(files)?;
    let digest = digest_line(files);
    let [kinds, nodes, visit, visit_list] = OUT_FILES;
    Ok(vec![
        (kinds, gen_kinds(&m, &digest)),
        (nodes, gen_nodes(&m, &digest)),
        (visit, gen_visit(&m, &digest)),
        (visit_list, gen_visit_list(&m, &digest)),
    ])
}

/// The three generated files, `(name, text)`, formatted.
pub fn generate(files: &[GrammarFile]) -> Result<Vec<(&'static str, String)>> {
    generate_raw(files)?
        .into_iter()
        .map(|(n, t)| Ok((n, rustfmt(&t).with_context(|| n.to_string())?)))
        .collect()
}

/// Generates from `grammar` into `out`; with `check`, compares with the files in `out` instead
/// of writing them. `Ok(false)`: stale.
pub fn run_in(grammar: &Path, out: &Path, check: bool) -> Result<bool> {
    let files = load(grammar)?;
    let generated = generate(&files)?;
    if check {
        let mut fresh = true;
        for (name, want) in &generated {
            let path = out.join(name);
            let have = std::fs::read_to_string(&path).unwrap_or_default();
            if have.replace("\r\n", "\n") != *want {
                eprintln!(
                    "gen-syntax: {} is stale; run `cargo xtask gen-syntax`",
                    path.display()
                );
                fresh = false;
            }
        }
        if fresh {
            println!("gen-syntax: {} is fresh", out.display());
        }
        Ok(fresh)
    } else {
        std::fs::create_dir_all(out).with_context(|| out.display().to_string())?;
        for (name, text) in &generated {
            let path = out.join(name);
            std::fs::write(&path, text).with_context(|| path.display().to_string())?;
        }
        println!("gen-syntax: wrote {}", out.display());
        Ok(true)
    }
}

/// `(check, grammar dir, out dir)`; the directories default to the repository's.
fn parse_args(args: &[String]) -> Result<(bool, Option<PathBuf>, Option<PathBuf>)> {
    let mut check = false;
    let mut grammar = None;
    let mut out = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--check" if !check => check = true,
            "--grammar" if grammar.is_none() => {
                grammar = Some(PathBuf::from(
                    it.next()
                        .ok_or_else(|| anyhow!("--grammar needs a directory"))?,
                ));
            }
            "--out" if out.is_none() => {
                out = Some(PathBuf::from(
                    it.next()
                        .ok_or_else(|| anyhow!("--out needs a directory"))?,
                ));
            }
            _ => bail!("usage: xtask gen-syntax [--check] [--grammar <dir>] [--out <dir>]"),
        }
    }
    Ok((check, grammar, out))
}

/// `cargo xtask gen-syntax [--check] [--grammar <dir>] [--out <dir>]`.
pub fn run() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(2).collect();
    let result = parse_args(&args).and_then(|(check, grammar, out)| {
        let root = crate::workspace_root();
        let grammar = grammar.unwrap_or_else(|| root.join(GRAMMAR_DIR));
        let out = out.unwrap_or_else(|| root.join(OUT_DIR));
        run_in(&grammar, &out, check)
    });
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("xtask gen-syntax: {e:#}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_root;

    fn grammar(core: &str, fragments: &[(&str, &str)]) -> Vec<GrammarFile> {
        let mut files = vec![GrammarFile {
            name: "core.ungram".to_string(),
            text: core.to_string(),
        }];
        for (n, t) in fragments {
            files.push(GrammarFile {
                name: n.to_string(),
                text: t.to_string(),
            });
        }
        files
    }

    /// A small core: the shared shape of the real one (`SourceFile`, `Stmt`, `Expr`).
    const MINI: &str = "SourceFile = Stmt*\n\
                        Stmt = SelectStmt | UnknownStmt\n\
                        UnknownStmt = 'op'*\n\
                        SelectStmt = 'SELECT' Expr (',' Expr)* WhereClause?\n\
                        WhereClause = 'WHERE' Expr\n\
                        Expr = Literal | BinExpr | ParenExpr\n\
                        Literal = 'number' | 'NULL'\n\
                        ParenExpr = '(' Expr ')'\n\
                        BinExpr = lhs:Expr op:('op' | 'AND') rhs:Expr\n";

    /// ## m5-t04b (carry M-c): a rule's allowed children are every node kind it names (typed
    /// enums flattened, wherever they appear) and every token literal; a kind without a rule
    /// allows nothing.
    #[test]
    fn allowed_children_are_the_rules_closed_set() {
        let m = model(&grammar(MINI, &[])).unwrap();
        let node = |k: &str| m.nodes.iter().find(|n| n.kind == k).unwrap();
        let (nodes, tokens) = node("SELECT_STMT").allowed.clone().unwrap();
        assert_eq!(
            nodes.into_iter().collect::<Vec<_>>(),
            ["BIN_EXPR", "LITERAL", "PAREN_EXPR", "WHERE_CLAUSE"]
        );
        assert_eq!(tokens.kinds, ["COMMA"]);
        assert_eq!(tokens.keywords, ["SELECT"]);
        let (nodes, tokens) = node("BIN_EXPR").allowed.clone().unwrap();
        assert_eq!(nodes.len(), 3);
        assert_eq!(
            (tokens.kinds, tokens.keywords),
            (vec!["OP"], vec!["AND".to_string()])
        );
        let (nodes, tokens) = node("SOURCE_FILE").allowed.clone().unwrap();
        assert!(nodes.contains("SELECT_STMT") && nodes.contains("UNKNOWN_STMT"));
        assert_eq!(tokens, Matcher::default());
        assert!(node("COPY_STMT").allowed.is_none());
        // The generated table says the same.
        let out = generate(&grammar(MINI, &[])).unwrap();
        let kinds = &out.iter().find(|(f, _)| *f == "kinds.rs").unwrap().1;
        assert!(kinds.contains("pub fn allowed_children(self) -> Option<AllowedChildren>"));
        assert!(kinds.contains("WHERE_CLAUSE => Some(AllowedChildren {"));
    }

    /// The complete core grammar is valid ungrammar, and every rule it names is defined in it
    /// (the dialect fragments add new nodes only). ## m5-t17 (named exception): except the
    /// dialect statements and expressions the shared `Stmt` and `Expr` enums name, which a
    /// fragment defines (`FRAGMENT_RULES_NAMED_BY_CORE`): core parses with those rules stubbed.
    #[test]
    fn core_ungram_parses_and_is_closed() {
        const FRAGMENT_RULES_NAMED_BY_CORE: &[&str] = &[
            "PragmaStmt",
            "AttachStmt",
            "DetachStmt",
            "VacuumStmt",
            "ReindexStmt",
            "AnalyzeStmt",
            "CreateVirtualTableStmt",
            "RaiseExpr",
            // ## m5-t14b: PostgreSQL's statements and `CreateTableStmt`'s partition key (`pg_stmt.ungram`).
            "CreateSequenceStmt",
            "AlterSequenceStmt",
            "CreateTypeStmt",
            "CreateDomainStmt",
            "CreateExtensionStmt",
            "CreatePolicyStmt",
            "AlterStmt",
            "RenameStmt",
            "CommentStmt",
            "ResetStmt",
            "CopyStmt",
            "CallStmt",
            "DoStmt",
            "LockStmt",
            "PrepareStmt",
            "ExecuteStmt",
            "DeallocateStmt",
            "DeclareCursorStmt",
            "FetchStmt",
            "CloseStmt",
            "ListenStmt",
            "UnlistenStmt",
            "NotifyStmt",
            "DiscardStmt",
            "RefreshMatviewStmt",
            // ## m5-t26 (R-M5-92, named exception): `DROP OWNED BY`.
            "DropOwnedStmt",
            "PartitionSpec",
            // ## m5-t14c: PostgreSQL's DDL nodes core names (`pg_stmt.ungram`).
            "OfType",
            "ConstraintAttribute",
            "TableNotNull",
            "ExcludeElem",
            "AlterTableCmd",
            "AlterColumnCmd",
            "SequenceOption",
            "RelOptions",
            "ObjectSignature",
            "SignedNumber",
            // ## m5-t14c: PostgreSQL's expression and table-function nodes (`pg_expr.ungram`).
            "PgFuncCall",
            "JsonTable",
            "XmlTable",
            "OverlapsExpr",
            "ColumnTarget",
            "RowsFrom",
            // ## m5-t15: MySQL/MariaDB `MATCH … AGAINST`, `FROM DUAL` (`mysql_query.ungram`).
            "MatchExpr",
            "DualTable",
            // ## m5-t16: MySQL's/MariaDB's statements and the parts core names (`mysql_stmt.ungram`).
            "CreateEventStmt",
            "CreateUserStmt",
            "CreateRoleStmt",
            "UseStmt",
            "XaStmt",
            "LoadDataStmt",
            "UnlockStmt",
            "HandlerStmt",
            "AdminStmt",
            "CompoundStmt",
            "IfStmt",
            "CaseStmt",
            "LoopStmt",
            "WhileStmt",
            "RepeatStmt",
            "LeaveStmt",
            "IterateStmt",
            "ReturnStmt",
            "DeclareStmt",
            "DeclareHandlerStmt",
            "OpenStmt",
            "FetchCursorStmt",
            "CloseCursorStmt",
            "SignalStmt",
            "GetDiagnosticsStmt",
            "UserName",
            "UserSpec",
            "SetPassword",
            "PrivLevel",
            "PartitionOptions",
            "ShowFrom",
            // ## m5-t16b: `SHOW COUNT(*)` (`mysql_stmt.ungram`).
            "ShowCount",
        ];
        let dir = crate::workspace_root().join(GRAMMAR_DIR);
        let files = grammar_files(&dir).unwrap();
        assert_eq!(
            files.first().and_then(|p| p.file_name()),
            Some("core.ungram".as_ref())
        );
        let mut text = std::fs::read_to_string(&files[0])
            .unwrap()
            .replace("\r\n", "\n");
        for name in FRAGMENT_RULES_NAMED_BY_CORE {
            text.push_str(&format!("\n{name} = 'op'\n"));
        }
        let g: Grammar = text.parse().unwrap();
        // Each stubbed rule is a fragment's: the files together define it once.
        let all = model(
            &files
                .iter()
                .map(|f| GrammarFile {
                    name: f.file_name().unwrap().to_string_lossy().into_owned(),
                    text: std::fs::read_to_string(f).unwrap(),
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();
        for name in FRAGMENT_RULES_NAMED_BY_CORE {
            assert!(
                all.nodes
                    .iter()
                    .any(|n| n.name == *name && n.file.as_deref() != Some("core.ungram")),
                "{name}"
            );
        }
        let names: Vec<&str> = g.iter().map(|n| g[n].name.as_str()).collect();
        assert!(names.len() > 200, "{}", names.len());
        for must in ["SourceFile", "Stmt", "SelectStmt", "Expr", "UnknownStmt"] {
            assert!(names.contains(&must), "{must}");
        }
        // Every token literal is a keyword (upper-case word), punctuation or a generic token.
        for t in g.tokens() {
            assert!(token_literal(&g[t].name).is_ok(), "token {:?}", g[t].name);
        }
    }

    #[test]
    fn names_convert_both_ways() {
        assert_eq!(upper_snake("SelectStmt"), "SELECT_STMT");
        assert_eq!(upper_snake("AtTimeZoneExpr"), "AT_TIME_ZONE_EXPR");
        assert_eq!(camel("CREATE_VIRTUAL_TABLE_STMT"), "CreateVirtualTableStmt");
        assert_eq!(snake("OrderByClause"), "order_by_clause");
        assert_eq!(plural("expr"), "exprs");
        assert_eq!(plural("alias"), "alias");
        assert_eq!(plural("array_bounds"), "array_bounds");
        assert_eq!(plural("frame_body"), "frame_bodies");
        assert_eq!(plural("key"), "keys");
        assert_eq!(token_literal("SELECT").unwrap().1, "select_kw");
        assert_eq!(token_literal("(").unwrap().1, "l_paren_token");
        assert_eq!(token_literal("::").unwrap().1, "colon_colon_token");
        assert!(token_literal("+").is_err());
        assert!(token_literal("select").is_err());
    }

    #[test]
    fn the_model_reads_kinds_fields_and_required_children() {
        let m = model(&grammar(MINI, &[])).unwrap();
        let kinds: Vec<&str> = m.nodes.iter().map(|n| n.kind.as_str()).collect();
        // Core rules in definition order, then the statements declared ahead.
        assert_eq!(
            &kinds[..7],
            [
                "SOURCE_FILE",
                "UNKNOWN_STMT",
                "SELECT_STMT",
                "WHERE_CLAUSE",
                "LITERAL",
                "PAREN_EXPR",
                "BIN_EXPR"
            ]
        );
        assert_eq!(kinds.len(), 7 + DECLARED_AHEAD.len());
        let cats: Vec<&str> = m.enums.iter().map(|e| e.category.as_str()).collect();
        assert_eq!(cats, ["STMT", "EXPR"]);
        assert_eq!(
            m.enums[0].variants[0],
            ("Select".into(), "SelectStmt".into())
        );
        let node = |k: &str| m.nodes.iter().find(|n| n.kind == k).unwrap();
        let select = node("SELECT_STMT");
        assert_eq!(select.required, ["EXPR"]);
        assert!(select.fields.contains(&Field::Children {
            method: "exprs".into(),
            ty: "Expr".into()
        }));
        assert!(select.fields.contains(&Field::Child {
            method: "where_clause".into(),
            ty: "WhereClause".into()
        }));
        let bin = node("BIN_EXPR");
        assert_eq!(bin.required, ["EXPR", "EXPR"]);
        assert!(bin.fields.contains(&Field::Nth {
            method: "rhs".into(),
            ty: "Expr".into(),
            index: 1
        }));
        assert!(
            bin.fields
                .iter()
                .any(|f| matches!(f, Field::Token { method, m } if method == "op"
                    && m.kinds == ["OP"] && m.keywords == ["AND"]))
        );
        assert!(node("LITERAL").required.is_empty());
        assert!(node("COPY_STMT").fields.is_empty() && node("COPY_STMT").file.is_none());
    }

    #[test]
    fn a_fragment_adds_nodes_after_the_declared_ahead_ones() {
        let m = model(&grammar(
            MINI,
            &[(
                "pg_x.ungram",
                "CopyStmt = 'COPY' Expr\nPgOnlyThing = 'THING' ParenExpr\n",
            )],
        ))
        .unwrap();
        let copy = m.nodes.iter().position(|n| n.kind == "COPY_STMT").unwrap();
        let first_ahead = m
            .nodes
            .iter()
            .position(|n| n.kind == DECLARED_AHEAD[0])
            .unwrap();
        assert_eq!(
            copy - first_ahead,
            16,
            "COPY_STMT keeps its declared-ahead slot"
        );
        assert_eq!(m.nodes[copy].required, ["EXPR"]);
        assert_eq!(m.nodes.last().unwrap().kind, "PG_ONLY_THING");
        // Core may not define a declared-ahead statement.
        let bad = format!("{MINI}CopyStmt = 'COPY'\n");
        assert!(model(&grammar(&bad, &[])).is_err());
    }

    #[test]
    fn what_the_reader_does_not_understand_is_an_error() {
        // An unknown token, an undefined rule, a duplicate rule (also across files), a list
        // under a label, a label whose position is not fixed, a label that is a Rust keyword.
        for (core, frag) in [
            (format!("{MINI}X = '+'\n"), ""),
            (format!("{MINI}X = Missing\n"), ""),
            (format!("{MINI}X = 'A'\nX = 'B'\n"), ""),
            (MINI.to_string(), "WhereClause = 'WHERE'\n"),
            (format!("{MINI}X = items:Expr*\n"), ""),
            (format!("{MINI}X = Expr? second:Expr\n"), ""),
            (format!("{MINI}X = first:Expr? Expr\n"), ""),
            (format!("{MINI}X = type:Expr\n"), ""),
            (format!("{MINI}X = Literal | Expr\n"), ""),
            // Fix round 1 M2: a label under a repetition, a label twice in one rule, a rule or
            // a label that would shadow an `AstNode` method or be a Rust keyword.
            (format!("{MINI}X = (one:Expr ',')*\n"), ""),
            (format!("{MINI}X = a:Expr 'AND' a:Expr\n"), ""),
            (format!("{MINI}X = a:Literal | a:ParenExpr\n"), ""),
            (format!("{MINI}X = syntax:Expr\n"), ""),
            (format!("{MINI}X = can_cast:Expr\n"), ""),
            (format!("{MINI}Type = 'T'\nX = Type\n"), ""),
            (format!("{MINI}Syntax = 'S'\nX = Syntax\n"), ""),
            // More readings than `MAX_ALTERNATIVES` (2^7 = 128).
            (
                format!("{MINI}X = {}\n", ["(Literal | ParenExpr)"; 7].join(" ")),
                "",
            ),
        ] {
            let frags: Vec<(&str, &str)> = if frag.is_empty() {
                vec![]
            } else {
                vec![("pg_bad.ungram", frag)]
            };
            assert!(
                model(&grammar(&core, &frags)).is_err(),
                "accepted: {core:?} + {frag:?}"
            );
        }
    }

    #[test]
    fn an_ambiguous_single_accessor_is_not_generated() {
        // `ParenExpr` is also an `Expr`: `paren_expr()` could answer the `Expr` child, and
        // `expr()` the `ParenExpr` one when the first is missing. Labels over one type fix it;
        // a label whose position the other type blurs is refused.
        let core = format!("{MINI}X = Expr 'IN' ParenExpr\nY = lhs:Expr 'IN' rhs:Expr\n");
        let m = model(&grammar(&core, &[])).unwrap();
        let x = m.nodes.iter().find(|n| n.kind == "X").unwrap();
        assert_eq!(x.ambiguous, ["expr", "paren_expr"]);
        assert!(
            x.fields
                .iter()
                .all(|f| f.method() != "paren_expr" && f.method() != "expr")
        );
        assert!(x.fields.iter().any(|f| f.method() == "in_kw"));
        let y = m.nodes.iter().find(|n| n.kind == "Y").unwrap();
        assert!(y.ambiguous.is_empty());
        assert!(y.fields.contains(&Field::Nth {
            method: "rhs".into(),
            ty: "Expr".into(),
            index: 1
        }));
        let blurred = format!("{MINI}Z = lhs:Expr 'IN' rhs:ParenExpr\n");
        assert!(model(&grammar(&blurred, &[])).is_err());
    }

    #[test]
    fn readings_expand_alternations_and_keep_keywords() {
        let core = format!(
            "{MINI}X = ('A' | 'B') Expr | 'C' 'D'? | Literal (',' Literal)*\n\
             Y = 'FOR' ('NO' 'KEY' | 'UPDATE' | 'SHARE')\n"
        );
        let m = model(&grammar(&core, &[])).unwrap();
        let node = |k: &str| m.nodes.iter().find(|n| n.kind == k).unwrap();
        let kw = |ws: &[&str]| {
            ReqG::Token(Matcher {
                keywords: ws.iter().map(|w| w.to_string()).collect(),
                ..Matcher::default()
            })
        };
        assert_eq!(
            node("X").alternatives,
            Some(vec![
                vec![kw(&["A", "B"]), ReqG::Node("EXPR".into())],
                vec![kw(&["C"])],
                vec![ReqG::Node("LITERAL".into())],
            ])
        );
        // Single-token branches merge into one set; the others stay readings of their own.
        assert_eq!(
            node("Y").alternatives,
            Some(vec![
                vec![kw(&["FOR"]), kw(&["UPDATE", "SHARE"])],
                vec![kw(&["FOR"]), kw(&["NO"]), kw(&["KEY"])],
            ])
        );
        assert_eq!(node("COPY_STMT").alternatives, None);
        // `'number' | 'NULL'`: one token set over a kind and a keyword.
        assert_eq!(
            node("LITERAL").alternatives,
            Some(vec![vec![ReqG::Token(Matcher {
                kinds: vec!["NUMBER"],
                keywords: vec!["NULL".to_string()],
                ops: vec![],
            })]])
        );
    }

    #[test]
    fn run_in_check_reports_a_stale_file() {
        let root = workspace_root();
        let dir = tempfile::tempdir().unwrap();
        let grammar = root.join(GRAMMAR_DIR);
        assert!(run_in(&grammar, dir.path(), false).unwrap());
        assert!(run_in(&grammar, dir.path(), true).unwrap());
        // A default body slipped into `VisitExhaustive` by hand: stale.
        let visit = dir.path().join("visit.rs");
        let text = std::fs::read_to_string(&visit).unwrap();
        let sig = "fn visit_select_stmt(&mut self, node: &ast::SelectStmt) -> Walk;";
        assert!(text.contains(sig));
        std::fs::write(
            &visit,
            text.replace(sig, &sig.replace(';', " { Walk::Children }")),
        )
        .unwrap();
        assert!(!run_in(&grammar, dir.path(), true).unwrap());
        // A missing file is stale too.
        assert!(run_in(&grammar, dir.path(), false).unwrap());
        std::fs::remove_file(dir.path().join("visit_list.rs")).unwrap();
        assert!(!run_in(&grammar, dir.path(), true).unwrap());
    }

    #[test]
    fn the_checked_in_files_are_fresh() {
        let root = workspace_root();
        assert!(run_in(&root.join(GRAMMAR_DIR), &root.join(OUT_DIR), true).unwrap());
    }

    #[test]
    fn a_fragment_node_makes_the_files_stale() {
        let root = workspace_root();
        let mut files = load(&root.join(GRAMMAR_DIR)).unwrap();
        files.push(GrammarFile {
            name: "pg_probe.ungram".to_string(),
            text: "ProbeOnlyStmt =\n  'PROBE' Expr\n".to_string(),
        });
        let generated = generate_raw(&files).unwrap();
        let kinds = &generated[0].1;
        assert!(kinds.contains("PROBE_ONLY_STMT"));
        let have = std::fs::read_to_string(root.join(OUT_DIR).join("kinds.rs")).unwrap();
        assert_ne!(
            kinds.lines().next(),
            have.lines().next(),
            "the digest line changes"
        );
    }

    #[test]
    fn arguments() {
        assert_eq!(parse_args(&[]).unwrap(), (false, None, None));
        let a: Vec<String> = ["--check", "--out", "o", "--grammar", "g"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            parse_args(&a).unwrap(),
            (true, Some(PathBuf::from("g")), Some(PathBuf::from("o")))
        );
        assert!(parse_args(&["--write".to_string()]).is_err());
        assert!(parse_args(&["--out".to_string()]).is_err());
        assert!(parse_args(&["--check".to_string(), "--check".to_string()]).is_err());
    }
}
