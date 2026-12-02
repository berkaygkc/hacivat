//! The Wadler/Leijen printer (SQL-FMT-01 steps 4-6; Task 29), after prettier's: a command
//! stack of (indentation, mode, doc); a group prints flat when all of it and what follows up to
//! the next possible line break fits in the remaining width (`fits`, bounded by that width);
//! `BreakParent`/`HardLine` break every enclosing group (a pre-pass,
//! [`Doc::propagated_breaks`]); line suffixes (trailing comments) are flushed before the next
//! line break; trailing whitespace is trimmed; line breaks are the file's dominant EOL
//! ([`dominant_eol`]); alignment cells are padded to a common **display** width
//! ([`display_width`]: East Asian wide 2, combining marks 0).
//!
//! Token emission (step 4): two texts printed next to each other get a space where joining
//! them would lex differently ([`needs_space`], the [`NEEDS_SPACE`] table) and a line break
//! after a line comment or between two PostgreSQL string literals ([`needs_newline`]). Texts
//! themselves are verbatim. Nothing here is a safety proof: [`crate::verify::check`] is.

use std::rc::Rc;

use sql_dialect::{DialectCtx, DialectId, LexDialect, lex_profile};
use sql_lexer::{LexState, TokenKind, lex_with_client};
use unicode_width::UnicodeWidthStr;

use crate::doc::{Doc, DocId, DocNode};

/// A line break.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Eol {
    Lf,
    CrLf,
}

impl Eol {
    pub fn as_str(self) -> &'static str {
        match self {
            Eol::Lf => "\n",
            Eol::CrLf => "\r\n",
        }
    }
}

/// One indentation unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndentStyle {
    Spaces(u8),
    Tab,
}

/// The columns a tab counts for when measuring.
pub const TAB_WIDTH: usize = 4;

/// What the printer needs to know.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PrintOptions {
    /// The line width (`line_width`, default 100).
    pub width: u16,
    pub indent: IndentStyle,
    pub eol: Eol,
    /// A cell wider than this (display columns) is not aligned (`max_align_width`, 40).
    pub max_align_width: u16,
    /// Whether the output ends with a line break.
    pub final_newline: bool,
    /// The dialect the texts are lexed in for [`needs_space`] and [`needs_newline`].
    pub ctx: DialectCtx,
}

impl PrintOptions {
    /// Width 100, two spaces, LF, `max_align_width` 40, no final line break.
    pub fn new(ctx: DialectCtx) -> Self {
        PrintOptions {
            width: 100,
            indent: IndentStyle::Spaces(2),
            eol: Eol::Lf,
            max_align_width: 40,
            final_newline: false,
            ctx,
        }
    }
}

/// The display width of `s` in columns (Unicode: East Asian wide and fullwidth 2, combining
/// marks and other zero-width characters 0, everything else 1).
pub fn display_width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// The line break most of `text`'s line breaks are: CRLF only if CRLF outnumbers lone LF.
pub fn dominant_eol(text: &str) -> Eol {
    let lf = text.bytes().filter(|&b| b == b'\n').count();
    let crlf = text.matches("\r\n").count();
    if crlf > lf - crlf { Eol::CrLf } else { Eol::Lf }
}

// ---------------------------------------------------------------------------------------------
// Token emission

/// How a character at the edge of a text joins its neighbour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// A name or number character: letters (any script), digits, `_`, `$`.
    Ident,
    /// A quote that opens a string or a quoted name.
    Quote,
    /// An operator character (PostgreSQL's set, `:` and MySQL's/SQLite's variable sigils).
    Op,
    Dot,
    Other,
}

fn is_pg(d: DialectId) -> bool {
    matches!(d, DialectId::Postgres | DialectId::PgWire(_))
}

fn class(c: char, d: DialectId) -> Class {
    match c {
        c if c.is_ascii_alphanumeric() || c == '_' || c == '$' || !c.is_ascii() => Class::Ident,
        '\'' | '"' => Class::Quote,
        // A backtick quotes a name in MySQL and SQLite; PostgreSQL reads it as an operator
        // character.
        '`' if is_pg(d) => Class::Op,
        '`' => Class::Quote,
        '+' | '-' | '*' | '/' | '<' | '>' | '=' | '~' | '!' | '@' | '#' | '%' | '^' | '&' | '|'
        | '?' | ':' => Class::Op,
        '.' => Class::Dot,
        _ => Class::Other,
    }
}

/// Characters that start a variable or parameter when a name follows them directly (`@a`,
/// `:a`, `?1`, `#a`).
const SIGILS: [char; 4] = ['@', '#', '?', ':'];

fn first(s: &str) -> Option<char> {
    s.chars().next()
}

fn last(s: &str) -> Option<char> {
    s.chars().next_back()
}

fn first_is(s: &str, d: DialectId, c: Class) -> bool {
    first(s).is_some_and(|ch| class(ch, d) == c)
}

fn last_is(s: &str, d: DialectId, c: Class) -> bool {
    last(s).is_some_and(|ch| class(ch, d) == c)
}

/// A number (`1`, `5.`, `.5`) or a variable/parameter (`$1`, `@a`, `:a`, `?1`, `#a`).
fn number_or_variable(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_digit() => true,
        Some('.') => chars.next().is_some_and(|c| c.is_ascii_digit()),
        Some(c) => c == '$' || SIGILS.contains(&c),
        None => false,
    }
}

fn number(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_digit() => true,
        Some('.') => chars.next().is_some_and(|c| c.is_ascii_digit()),
        _ => false,
    }
}

/// One row of the spacing table: two neighbours that lex differently when joined.
#[derive(Debug, Clone, Copy)]
pub struct SpaceRule {
    /// What the row guards against.
    pub name: &'static str,
    applies: fn(&str, &str, DialectId) -> bool,
}

impl SpaceRule {
    /// Whether the row asks for a space between `prev` and `next`.
    pub fn applies(&self, prev: &str, next: &str, d: DialectId) -> bool {
        (self.applies)(prev, next, d)
    }
}

/// When two adjacent texts need a space between them (alg/13 SQL-FMT-01 step 4; found by
/// lexing every pair of edge tokens joined and apart in each dialect). Each row is necessary:
/// `tests/verify.rs` (`needs_space_keeps_every_hazard_token_equivalent`) holds a pair per row
/// that joined lexes differently and that the printer must keep apart.
pub const NEEDS_SPACE: &[SpaceRule] = &[
    SpaceRule {
        // `select a`, `a $1`, `a $$x$$`, `1 a`, `$1 2`.
        name: "two names or numbers merge into one",
        applies: |p, n, d| last_is(p, d, Class::Ident) && first_is(n, d, Class::Ident),
    },
    SpaceRule {
        // `e 'x'` is no `E'x'`, `b '01'` no bit string, `n 'x'` no national string.
        name: "a name before a quote becomes a string prefix",
        applies: |p, n, d| last_is(p, d, Class::Ident) && first_is(n, d, Class::Quote),
    },
    SpaceRule {
        // `'a' 'b'` is no `'a''b'` (one literal with a quote); the same for `"` and backticks.
        name: "two quoted tokens become one with an escaped quote",
        applies: |p, n, d| last_is(p, d, Class::Quote) && first_is(n, d, Class::Quote),
    },
    SpaceRule {
        // `- -` is no `--` comment, `/ *` no comment, `< =`, `= >`, `! =`, `: :`.
        name: "two operators merge into one, or into a comment",
        applies: |p, n, d| last_is(p, d, Class::Op) && first_is(n, d, Class::Op),
    },
    SpaceRule {
        // `@ a`, `: b`, `? 1`, `# a`, `@ .`: a variable or a parameter. PostgreSQL's cast
        // `::` before a type name is safe.
        name: "a sigil before a name becomes a variable or a parameter",
        applies: |p, n, d| {
            last(p).is_some_and(|c| SIGILS.contains(&c))
                && (first_is(n, d, Class::Ident)
                    || first_is(n, d, Class::Quote)
                    || first_is(n, d, Class::Dot))
                && !(is_pg(d) && p.ends_with("::") && first_is(n, d, Class::Ident))
        },
    },
    SpaceRule {
        // `1 .5`, `1 .`, `$1 .`, `@a .b` (MySQL variable names hold dots).
        name: "a dot after a number or a variable joins it",
        applies: |p, n, d| {
            last_is(p, d, Class::Ident) && number_or_variable(p) && first(n) == Some('.')
        },
    },
    SpaceRule {
        // `. 1` is no `.1`.
        name: "a digit after a dot becomes a number",
        applies: |p, n, _| last(p) == Some('.') && first(n).is_some_and(|c| c.is_ascii_digit()),
    },
    SpaceRule {
        // `5. _utf8` (SQLite reads `5._utf8` on).
        name: "a name after a number's dot joins the number",
        applies: |p, n, d| last(p) == Some('.') && number(p) && first_is(n, d, Class::Ident),
    },
    SpaceRule {
        // `5. .`: PostgreSQL's `..`.
        name: "two dots become one token",
        applies: |p, n, _| last(p) == Some('.') && first(n) == Some('.'),
    },
    SpaceRule {
        // SQLite variable names take a `(…)` suffix: `$a (1)` is no `$a(1)`.
        name: "an SQLite variable swallows a following (",
        applies: |p, n, d| {
            d == DialectId::Sqlite
                && first(p).is_some_and(|c| matches!(c, '$' | ':' | '@' | '#'))
                && first(n) == Some('(')
        },
    },
    SpaceRule {
        // `u & 'x'` is no `U&'x'` Unicode string.
        name: "a quote after & becomes a Unicode string",
        applies: |p, n, d| last(p) == Some('&') && first_is(n, d, Class::Quote),
    },
];

/// Whether `prev` and `next`, printed next to each other, need a space to lex as they did
/// apart ([`NEEDS_SPACE`]).
pub fn needs_space(prev: &str, next: &str, ctx: &DialectCtx) -> bool {
    NEEDS_SPACE.iter().any(|r| r.applies(prev, next, ctx.id))
}

/// Whether a token is string-like for PostgreSQL's continuation rule: a string, a bit or hex
/// string, psql's quoted `:'var'` (interpolated as a quoted literal).
fn stringlike(kind: TokenKind, text: &str) -> bool {
    matches!(
        kind,
        TokenKind::String | TokenKind::BitString | TokenKind::HexString
    ) || (kind == TokenKind::ClientVar && text.starts_with(":'"))
}

/// Whether the first (`last == false`) or last non-whitespace token of `text`, lexed as
/// `verify` lexes (the dialect's client commands included), passes `test`.
fn edge_is(
    text: &str,
    ctx: &DialectCtx,
    profile: &LexDialect,
    last: bool,
    test: impl Fn(TokenKind, &str) -> bool,
) -> bool {
    let lexed = lex_with_client(
        text,
        profile,
        ctx.modes,
        &LexState::Initial,
        crate::verify::client_for(ctx.id),
    );
    let code = |i: &usize| !matches!(lexed.kind(*i), TokenKind::Whitespace | TokenKind::Newline);
    let at = if last {
        (0..lexed.len()).rev().find(code)
    } else {
        (0..lexed.len()).find(code)
    };
    at.is_some_and(|i| {
        let r = lexed.range(i);
        test(
            lexed.kind(i),
            &text[usize::from(r.start())..usize::from(r.end())],
        )
    })
}

/// Whether `next`, printed after `prev` on the same line, must go to a new line instead:
/// after a line comment (it would swallow `next`), and between two PostgreSQL string-like
/// tokens (strings, bit and hex strings, psql's `:'var'`: only a line break between them makes
/// them one continued literal, as they were).
pub fn needs_newline(prev: &str, next: &str, ctx: &DialectCtx) -> bool {
    let Ok(profile) = lex_profile(ctx) else {
        // No lexer: anything that may hold a line comment ends its line.
        return prev.contains("--") || prev.contains('#') || prev.contains("//");
    };
    if (prev.contains('-') || prev.contains('#') || prev.contains('/'))
        && edge_is(prev, ctx, profile, true, |k, _| k == TokenKind::LineComment)
    {
        return true;
    }
    is_pg(ctx.id)
        && prev.ends_with('\'')
        && next.contains('\'')
        && edge_is(prev, ctx, profile, true, stringlike)
        && edge_is(next, ctx, profile, false, stringlike)
}

// ---------------------------------------------------------------------------------------------
// Printing

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Flat,
    Break,
}

#[derive(Debug)]
struct Indentation {
    text: String,
    width: usize,
}

#[derive(Debug, Clone, Copy)]
enum Item {
    Node(DocId),
    /// Spaces after an aligned cell.
    Pad(usize),
    /// A line break forced by [`needs_newline`].
    Newline,
    /// A fill's parts from this index on.
    FillFrom(DocId, usize),
    /// A concat's parts from this index on (`fits` walks lazily, so it stays bounded).
    ConcatFrom(DocId, usize),
}

#[derive(Debug, Clone)]
struct Cmd {
    ind: Rc<Indentation>,
    mode: Mode,
    item: Item,
}

/// `fits` walks at most this many nodes per column of the remaining width (plus
/// [`FITS_STEPS_BASE`]).
const FITS_STEPS_PER_COLUMN: usize = 16;
const FITS_STEPS_BASE: usize = 256;

/// Prints `root` of `doc`.
pub fn print(doc: &Doc, root: DocId, opts: &PrintOptions) -> String {
    let mut p = Printer::new(doc, root, opts);
    p.run(root);
    p.finish()
}

struct Printer<'a> {
    doc: &'a Doc,
    opts: &'a PrintOptions,
    breaks: Vec<bool>,
    group_modes: Vec<Option<Mode>>,
    /// Per node: the padding after an aligned cell (`None`: not aligned).
    pads: Vec<Option<usize>>,
    out: String,
    /// The display column the next character lands in.
    pos: usize,
    line_suffixes: Vec<Cmd>,
    /// The last text printed on the current line (its byte range in `out`).
    last_token: Option<std::ops::Range<usize>>,
    /// Nothing was printed since `last_token`.
    glued: bool,
}

impl<'a> Printer<'a> {
    fn new(doc: &'a Doc, root: DocId, opts: &'a PrintOptions) -> Self {
        let (groups, _) = doc.id_counts();
        Printer {
            doc,
            opts,
            breaks: doc.propagated_breaks(),
            group_modes: vec![None; groups],
            pads: align_pads(doc, root, opts),
            out: String::new(),
            pos: 0,
            line_suffixes: Vec::new(),
            last_token: None,
            glued: false,
        }
    }

    fn unit(&self, ind: &Indentation) -> Indentation {
        match self.opts.indent {
            IndentStyle::Spaces(n) => Indentation {
                text: format!("{}{}", ind.text, " ".repeat(usize::from(n))),
                width: ind.width + usize::from(n),
            },
            IndentStyle::Tab => Indentation {
                text: format!("{}\t", ind.text),
                width: ind.width + TAB_WIDTH,
            },
        }
    }

    fn run(&mut self, root: DocId) {
        let top = Rc::new(Indentation {
            text: String::new(),
            width: 0,
        });
        let mut cmds = vec![Cmd {
            ind: top,
            mode: Mode::Break,
            item: Item::Node(root),
        }];
        loop {
            let Some(cmd) = cmds.pop() else {
                if self.line_suffixes.is_empty() {
                    break;
                }
                cmds.extend(self.line_suffixes.drain(..).rev());
                continue;
            };
            match cmd.item {
                Item::Pad(n) => {
                    self.out.extend(std::iter::repeat_n(' ', n));
                    self.pos += n;
                    self.glued = false;
                }
                Item::Newline => self.newline(&cmd.ind),
                Item::FillFrom(id, from) => self.fill(&cmd, id, from, &mut cmds),
                Item::ConcatFrom(id, from) => {
                    let doc = self.doc;
                    if let DocNode::Concat(parts) = doc.node(id) {
                        for &part in parts[from..].iter().rev() {
                            cmds.push(Cmd {
                                item: Item::Node(part),
                                ..cmd.clone()
                            });
                        }
                    }
                }
                Item::Node(id) => self.node(cmd, id, &mut cmds),
            }
        }
    }

    fn node(&mut self, cmd: Cmd, id: DocId, cmds: &mut Vec<Cmd>) {
        let doc = self.doc;
        let with = |item: Item, mode: Mode| Cmd {
            ind: Rc::clone(&cmd.ind),
            mode,
            item,
        };
        match doc.node(id) {
            DocNode::Text(text) => {
                if let Some(prev) = self.last_token.clone()
                    && needs_newline(&self.out[prev], text, &self.opts.ctx)
                {
                    if self.line_suffixes.is_empty() {
                        self.newline(&cmd.ind);
                    } else {
                        cmds.push(cmd.clone());
                        cmds.push(with(Item::Newline, cmd.mode));
                        cmds.extend(self.line_suffixes.drain(..).rev());
                        return;
                    }
                }
                self.text(text);
            }
            DocNode::Space => self.space(),
            DocNode::Line if cmd.mode == Mode::Flat => self.space(),
            DocNode::SoftLine if cmd.mode == Mode::Flat => {}
            DocNode::Line | DocNode::SoftLine | DocNode::HardLine => {
                if self.line_suffixes.is_empty() {
                    self.newline(&cmd.ind);
                } else {
                    cmds.push(cmd);
                    cmds.extend(self.line_suffixes.drain(..).rev());
                }
            }
            DocNode::Group { id: gid, contents } => {
                let broken = self.breaks[id.index()];
                let mode = if broken {
                    Mode::Break
                } else if cmd.mode == Mode::Flat {
                    Mode::Flat
                } else {
                    let width = self.remaining();
                    if self.fits(
                        vec![(Mode::Flat, Item::Node(*contents))],
                        cmds,
                        width,
                        false,
                    ) {
                        Mode::Flat
                    } else {
                        Mode::Break
                    }
                };
                if let Some(slot) = self.group_modes.get_mut(gid.index()) {
                    *slot = Some(mode);
                }
                cmds.push(with(Item::Node(*contents), mode));
            }
            DocNode::Indent(contents) => cmds.push(Cmd {
                ind: Rc::new(self.unit(&cmd.ind)),
                mode: cmd.mode,
                item: Item::Node(*contents),
            }),
            DocNode::Align(n, contents) => cmds.push(Cmd {
                ind: Rc::new(Indentation {
                    text: format!("{}{}", cmd.ind.text, " ".repeat(usize::from(*n))),
                    width: cmd.ind.width + usize::from(*n),
                }),
                mode: cmd.mode,
                item: Item::Node(*contents),
            }),
            DocNode::IfBreak {
                broken,
                flat,
                group,
            } => {
                let mode = self.if_break_mode(*group, cmd.mode);
                let branch = if mode == Mode::Break { broken } else { flat };
                cmds.push(with(Item::Node(*branch), cmd.mode));
            }
            DocNode::Fill(_) => self.fill(&cmd, id, 0, cmds),
            DocNode::LineSuffix(contents) => {
                self.line_suffixes
                    .push(with(Item::Node(*contents), cmd.mode));
            }
            DocNode::BreakParent => {}
            DocNode::Concat(_) => cmds.push(with(Item::ConcatFrom(id, 0), cmd.mode)),
            DocNode::AlignGroup { contents, .. } => {
                cmds.push(with(Item::Node(*contents), cmd.mode))
            }
            DocNode::AlignCell { contents, .. } => match self.pads[id.index()] {
                Some(pad) => {
                    cmds.push(with(Item::Pad(pad), cmd.mode));
                    cmds.push(with(Item::Node(*contents), Mode::Flat));
                }
                None => cmds.push(with(Item::Node(*contents), cmd.mode)),
            },
        }
    }

    fn if_break_mode(&self, group: Option<crate::doc::GroupId>, mode: Mode) -> Mode {
        match group {
            Some(g) => self
                .group_modes
                .get(g.index())
                .copied()
                .flatten()
                .unwrap_or(Mode::Flat),
            None => mode,
        }
    }

    fn remaining(&self) -> isize {
        isize::try_from(usize::from(self.opts.width)).unwrap_or(isize::MAX)
            - isize::try_from(self.pos).unwrap_or(isize::MAX)
    }

    fn text(&mut self, text: &str) {
        if self.glued
            && let Some(prev) = self.last_token.clone()
            && needs_space(&self.out[prev], text, &self.opts.ctx)
        {
            self.out.push(' ');
            self.pos += 1;
        }
        let start = self.out.len();
        self.out.push_str(text);
        self.pos = match text.rfind('\n') {
            Some(nl) => display_width(&text[nl + 1..]),
            None => self.pos + display_width(text),
        };
        self.last_token = Some(start..self.out.len());
        self.glued = true;
    }

    fn space(&mut self) {
        self.out.push(' ');
        self.pos += 1;
        self.glued = false;
    }

    fn trim_trailing(&mut self) {
        let kept = self.out.trim_end_matches([' ', '\t']).len();
        self.out.truncate(kept);
    }

    fn newline(&mut self, ind: &Indentation) {
        self.trim_trailing();
        self.out.push_str(self.opts.eol.as_str());
        self.out.push_str(&ind.text);
        self.pos = ind.width;
        self.last_token = None;
        self.glued = false;
    }

    /// prettier's fill: each content flat if it fits, each separator broken unless the next
    /// content fits after it.
    fn fill(&mut self, cmd: &Cmd, id: DocId, from: usize, cmds: &mut Vec<Cmd>) {
        let doc = self.doc;
        let DocNode::Fill(parts) = doc.node(id) else {
            return;
        };
        let rest = parts.len().saturating_sub(from);
        if rest == 0 {
            return;
        }
        let at = |mode: Mode, part: DocId| Cmd {
            ind: Rc::clone(&cmd.ind),
            mode,
            item: Item::Node(part),
        };
        let width = self.remaining();
        let content = parts[from];
        let content_fits = self.fits(vec![(Mode::Flat, Item::Node(content))], &[], width, true);
        let content_mode = if content_fits {
            Mode::Flat
        } else {
            Mode::Break
        };
        if rest == 1 {
            cmds.push(at(content_mode, content));
            return;
        }
        let separator = parts[from + 1];
        if rest == 2 {
            cmds.push(at(content_mode, separator));
            cmds.push(at(content_mode, content));
            return;
        }
        let second = parts[from + 2];
        let both_fit = self.fits(
            vec![
                (Mode::Flat, Item::Node(second)),
                (Mode::Flat, Item::Node(separator)),
                (Mode::Flat, Item::Node(content)),
            ],
            &[],
            width,
            true,
        );
        cmds.push(Cmd {
            ind: Rc::clone(&cmd.ind),
            mode: cmd.mode,
            item: Item::FillFrom(id, from + 2),
        });
        let separator_mode = if both_fit { Mode::Flat } else { Mode::Break };
        cmds.push(at(separator_mode, separator));
        cmds.push(at(content_mode, content));
    }

    /// Whether `next` (a stack: the last item first) and then the rest of the commands up to
    /// the first line break fit in `width` columns. Each step uses up width or descends one
    /// node, so the walk stops after about `width` texts (bounded lookahead).
    fn fits(
        &self,
        mut next: Vec<(Mode, Item)>,
        rest: &[Cmd],
        mut width: isize,
        must_be_flat: bool,
    ) -> bool {
        let mut rest_idx = rest.len();
        let wide = |w: usize| isize::try_from(w).unwrap_or(isize::MAX);
        // Zero-width nodes (empty texts, flat soft lines, wrappers) use up no width: the walk is
        // also bounded in steps (## m5-t29-fr1). Running out answers "does not fit", which only
        // breaks a line (safe).
        let mut steps = FITS_STEPS_PER_COLUMN
            .saturating_mul(
                usize::try_from(width.max(0))
                    .unwrap_or(usize::MAX)
                    .saturating_add(1),
            )
            .saturating_add(FITS_STEPS_BASE);
        while width >= 0 {
            if steps == 0 {
                return false;
            }
            steps -= 1;
            let (mode, item) = match next.pop() {
                Some(x) => x,
                None => {
                    if rest_idx == 0 {
                        return true;
                    }
                    rest_idx -= 1;
                    (rest[rest_idx].mode, rest[rest_idx].item)
                }
            };
            let id = match item {
                Item::Pad(n) => {
                    width -= wide(n);
                    continue;
                }
                Item::Newline => return true,
                Item::FillFrom(id, i) | Item::ConcatFrom(id, i) => {
                    if let DocNode::Fill(parts) | DocNode::Concat(parts) = self.doc.node(id)
                        && let Some(&part) = parts.get(i)
                    {
                        let more = match item {
                            Item::FillFrom(..) => Item::FillFrom(id, i + 1),
                            _ => Item::ConcatFrom(id, i + 1),
                        };
                        next.push((mode, more));
                        next.push((mode, Item::Node(part)));
                    }
                    continue;
                }
                Item::Node(id) => id,
            };
            match self.doc.node(id) {
                DocNode::Text(text) => match text.find('\n') {
                    Some(nl) => return width - wide(display_width(&text[..nl])) >= 0,
                    None => width -= wide(display_width(text)),
                },
                DocNode::Space => width -= 1,
                DocNode::Line if mode == Mode::Flat => width -= 1,
                DocNode::SoftLine if mode == Mode::Flat => {}
                DocNode::Line | DocNode::SoftLine | DocNode::HardLine => return true,
                DocNode::Group { contents, .. } => {
                    let broken = self.breaks[id.index()];
                    if must_be_flat && broken {
                        return false;
                    }
                    let m = if broken { Mode::Break } else { mode };
                    next.push((m, Item::Node(*contents)));
                }
                DocNode::Indent(contents)
                | DocNode::Align(_, contents)
                | DocNode::AlignGroup { contents, .. } => next.push((mode, Item::Node(*contents))),
                DocNode::AlignCell { contents, .. } => match self.pads[id.index()] {
                    Some(pad) => {
                        next.push((mode, Item::Pad(pad)));
                        next.push((Mode::Flat, Item::Node(*contents)));
                    }
                    None => next.push((mode, Item::Node(*contents))),
                },
                DocNode::IfBreak {
                    broken,
                    flat,
                    group,
                } => {
                    let m = self.if_break_mode(*group, mode);
                    next.push((
                        mode,
                        Item::Node(if m == Mode::Break { *broken } else { *flat }),
                    ));
                }
                DocNode::Fill(_) => next.push((mode, Item::FillFrom(id, 0))),
                DocNode::Concat(_) => next.push((mode, Item::ConcatFrom(id, 0))),
                DocNode::LineSuffix(_) | DocNode::BreakParent => {}
            }
        }
        false
    }

    fn finish(mut self) -> String {
        self.trim_trailing();
        if self.opts.final_newline {
            self.out.push_str(self.opts.eol.as_str());
        }
        self.out
    }
}

// ---------------------------------------------------------------------------------------------
// Alignment (SQL-FMT-01 step 5, the measuring half; Task 30's `align` decides what to align)

/// The flat display width of `id`; `None` if it cannot print on one line (a hard break, a
/// break parent, a text with a line break).
fn flat_width(doc: &Doc, id: DocId) -> Option<usize> {
    let mut width = 0usize;
    let mut stack = vec![id];
    while let Some(id) = stack.pop() {
        match doc.node(id) {
            DocNode::Text(t) => {
                if t.contains('\n') {
                    return None;
                }
                width += display_width(t);
            }
            DocNode::Space | DocNode::Line => width += 1,
            DocNode::SoftLine | DocNode::LineSuffix(_) => {}
            DocNode::HardLine | DocNode::BreakParent => return None,
            DocNode::Group { contents, .. }
            | DocNode::Indent(contents)
            | DocNode::Align(_, contents)
            | DocNode::AlignGroup { contents, .. }
            | DocNode::AlignCell { contents, .. } => stack.push(*contents),
            DocNode::IfBreak { flat, .. } => stack.push(*flat),
            DocNode::Fill(parts) | DocNode::Concat(parts) => stack.extend(parts.iter().copied()),
        }
    }
    Some(width)
}

/// The padding after each aligned cell reachable from `root`. Per alignment group: a row is
/// left out when one of its cells cannot print flat or is wider than `max_align_width`; with
/// fewer than two rows left the group aligns nothing; each column is as wide as its widest
/// cell among the rows left; a row's last cell is not padded.
/// One alignment cell: its column, its node and its flat width.
type Cell = (u16, DocId, Option<usize>);

fn align_pads(doc: &Doc, root: DocId, opts: &PrintOptions) -> Vec<Option<usize>> {
    use std::collections::BTreeMap;

    let mut pads = vec![None; doc.len()];
    let (_, align_groups) = doc.id_counts();
    if align_groups == 0 {
        return pads;
    }
    // (group, row) → [(col, cell, width)].
    let mut rows: BTreeMap<(usize, u32), Vec<Cell>> = BTreeMap::new();
    let mut seen = vec![false; doc.len()];
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if std::mem::replace(&mut seen[id.index()], true) {
            continue;
        }
        match doc.node(id) {
            DocNode::AlignCell {
                group,
                row,
                col,
                contents,
            } => {
                rows.entry((group.index(), *row)).or_default().push((
                    *col,
                    id,
                    flat_width(doc, *contents),
                ));
                stack.push(*contents);
            }
            DocNode::Group { contents, .. }
            | DocNode::Indent(contents)
            | DocNode::Align(_, contents)
            | DocNode::AlignGroup { contents, .. }
            | DocNode::LineSuffix(contents) => stack.push(*contents),
            DocNode::IfBreak { broken, flat, .. } => stack.extend([*broken, *flat]),
            DocNode::Fill(parts) | DocNode::Concat(parts) => stack.extend(parts.iter().copied()),
            DocNode::Text(_)
            | DocNode::Space
            | DocNode::Line
            | DocNode::SoftLine
            | DocNode::HardLine
            | DocNode::BreakParent => {}
        }
    }
    let cap = usize::from(opts.max_align_width);
    let kept = |cells: &[Cell]| cells.iter().all(|(_, _, w)| w.is_some_and(|w| w <= cap));
    for group in 0..align_groups {
        let group_rows: Vec<_> = rows
            .range((group, 0)..=(group, u32::MAX))
            .filter(|(_, cells)| kept(cells))
            .collect();
        if group_rows.len() < 2 {
            continue;
        }
        let mut widths: BTreeMap<u16, usize> = BTreeMap::new();
        for (_, cells) in &group_rows {
            for (col, _, w) in cells.iter() {
                let w = w.unwrap_or(0);
                let slot = widths.entry(*col).or_default();
                *slot = (*slot).max(w);
            }
        }
        for (_, cells) in group_rows {
            let last_col = cells.iter().map(|(c, _, _)| *c).max();
            for (col, cell, w) in cells {
                if Some(*col) == last_col {
                    continue;
                }
                let w = w.unwrap_or(0);
                pads[cell.index()] = Some(widths.get(col).copied().unwrap_or(w).saturating_sub(w));
            }
        }
    }
    pads
}
