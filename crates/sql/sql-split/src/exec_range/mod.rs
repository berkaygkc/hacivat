//! Caret or selection to execution units, with the D-011 policies and chooser candidates
//! (SQL-SPLIT-04 aligned to D-011, R-M3-8; Task 13).
//!
//! One function, [`resolve`], serves the Run preview (`SplitMode::Editor`) and execution
//! (`SplitMode::Execution`): they agree on every exact statement, and execution never returns
//! a unit that crosses a heuristic boundary (an uncertain one is `Ambiguous`).
//!
//! **One agreed split (R-M3-8).** Both modes read the same statements: the editor's split,
//! which is what the preview draws. They differ in one thing only: execution refuses a unit
//! that is not certain, where the preview returns it to be drawn as uncertain. A unit is
//! certain when its statement is `Exact` in the editor's split and the execution split holds
//! a certain statement with the same strict range. So what Run sends is always a range the
//! preview showed as exact, and an uncertain preview never runs: Run asks.
//!
//! **What a unit is.** Its range is the statement's strict range: the text sent, with no
//! terminator and no leading comments (those are the unit's `title_comment`).
//!
//! **The statement at a caret** (`alg/10` SQL-SPLIT-04 step 2), in this order:
//! 1. the statement whose smart range holds the caret, ends included: its attached leading
//!    comments (no blank line between), its terminator, and a comment after the terminator on
//!    the same line (the split layer's ownership, SQL-SPLIT-02). So a caret right after the
//!    `;`, at the statement's first character, inside a string or a dollar-quoted body is
//!    inside. Where two statements touch (`SELECT 1;┃SELECT 2;`) the earlier one is meant;
//! 2. a client command Hacivat does not run (`\echo`, `source`, `.mode`) at the caret is
//!    `UnsupportedClientCommand`;
//! 3. a caret after a statement on its line, with only spaces or tabs between them and
//!    nothing but white space after it on that line, means that statement;
//! 4. otherwise the caret is outside every statement (a blank line, a comment set apart by a
//!    blank line, an empty `;`, a `DELIMITER` line) and the outside policy decides.
//!
//! [`caret_statement`] names the statement of steps 1 and 3 by this same code; the Run preview
//! carries a caret's answer to every other caret that means it (## m4b-demofix-6 (F13)).
//!
//! **Refusals** (fail closed; nothing is sent):
//! - Execution mode answers `Ambiguous` when a unit it would return is not certain
//!   ([`Split::is_certain`] in both splits). Under `Ask`, an uncertain statement at the
//!   caret is `Ambiguous`, and so is a refused candidate the chooser would open on (the
//!   remembered kind): Run never runs a smaller range in its place. Any other candidate it
//!   would refuse is left out, so the chooser offers only what can run.
//! - Editor mode returns heuristic statements as units: the preview draws them as uncertain.
//!   Under `Ask`, where Run will run or ask, the preview leaves out the same candidates, so
//!   the two answers are equal: a chooser is never previewed over an immediate run.
//! - A run of several statements (whole script, from the caret, below the caret, several
//!   carets, an expanded selection) that spans an unsupported client command answers
//!   `UnsupportedClientCommand` in both modes: Hacivat would not run the script as its client
//!   does. A whole-script run spans the whole text.
//! - A selection has one answer for both modes, and it never holds a heuristic statement.
//!   `AsSeparate` splits it on its own from the lexer state and client delimiter at its
//!   start. Any uncertain boundary or unsupported client command in it refuses the whole
//!   selection. A selection whose start or end is inside a token of the document is refused
//!   ([`DocSnapshot::selection_cuts`], decided from the document's own tokens): the server
//!   reads the sent text from a clean state, so the rest of a string, a quoted name, a
//!   dollar-quoted body, a word or a number is not what the document shows. Inside an
//!   executable comment or an optimizer hint (openers included) the server reads code, so
//!   that is refused too. So is a selection that reaches `COPY` rows from inside their
//!   statement: the rows are data. White space and plain comments are not cut: text selected
//!   inside a `--` comment runs as selected, and the rest of a `/* … */` comment is trivia. A
//!   selection that starts inside a client command's line is `UnsupportedClientCommand`.
//! - `AsOne` (and `SmartExpand` without a boundary inside) returns one `Verbatim` unit, the
//!   selection without its outer white space, only when that text, read alone, is certain and
//!   holds no client command and no `COPY` data. No M3a Run action chooses it.
//!
//! **Several carets** each resolve as a statement (`Ask` runs the statement: a chooser per
//! caret has no meaning); the units are united by range, in text order. Units that overlap
//! without being the same range are refused (`OverlappingUnits`).

mod candidates;
mod policy;

use sql_lexer::LexState;
/// The offsets and ranges this API speaks in (`sql-text`'s), for callers that reach the text
/// layer only through this crate.
pub use sql_text::{TextRange, TextSize};

pub use candidates::{
    Candidate, CandidateKind, CaretOrSelection, LABEL_MAX_CHARS, RangeResolution, SubqueryOracle,
    UnitKind, UnitSpan,
};
// ## m5-t28 (R-M5-34): the lexical subquery holds.
pub use candidates::{QUERY_HOLD_SCAN, in_query_hold, opens_query, query_holds};
pub use policy::{ExecPolicy, InsidePolicy, OutsidePolicy, SelectionPolicy};

use crate::document::DocSnapshot;
use crate::item::{
    AmbiguityReason, AmbiguousBoundary, ClientSegment, Item, Split, SplitMode, Stmt, overlaps,
};
use crate::splitter::{SplitStart, size, split_from};
use candidates::{dedupe, label_for, preselect};

/// What `at` runs under `policy` in `mode` (Task 13); `remembered` is the console's last
/// chosen kind, preselected in the chooser.
///
/// Pure and deterministic; O(statements) at worst (a whole-script candidate lists every
/// unit). It blocks on nothing, but the caller keeps it off the UI thread for large texts.
pub fn resolve(
    doc: &DocSnapshot,
    at: &[CaretOrSelection],
    policy: &ExecPolicy,
    mode: SplitMode,
    subq: Option<&dyn SubqueryOracle>,
    remembered: Option<CandidateKind>,
) -> RangeResolution {
    match at {
        [] => RangeResolution::NothingToRun,
        [one] => resolve_one(doc, *one, policy, mode, subq, remembered),
        many => resolve_many(doc, many, policy, mode, subq),
    }
}

fn resolve_one(
    doc: &DocSnapshot,
    at: CaretOrSelection,
    policy: &ExecPolicy,
    mode: SplitMode,
    subq: Option<&dyn SubqueryOracle>,
    remembered: Option<CandidateKind>,
) -> RangeResolution {
    match at {
        CaretOrSelection::Selection(r) if !r.is_empty() => selection(doc, r, policy),
        CaretOrSelection::Selection(r) => caret(doc, r.start(), policy, mode, subq, remembered),
        CaretOrSelection::Caret(c) => caret(doc, c, policy, mode, subq, remembered),
    }
}

/// Several carets or selections: each resolves on its own (a caret under `Ask` as its
/// statement), and the units are united by range in text order.
fn resolve_many(
    doc: &DocSnapshot,
    many: &[CaretOrSelection],
    policy: &ExecPolicy,
    mode: SplitMode,
    subq: Option<&dyn SubqueryOracle>,
) -> RangeResolution {
    let mut each = *policy;
    if each.inside == InsidePolicy::Ask {
        each.inside = InsidePolicy::SmallestStatement;
    }
    let (mut units, mut ambiguous) = (Vec::new(), Vec::new());
    for at in many {
        match resolve_one(doc, *at, &each, mode, subq, None) {
            RangeResolution::Units(u) => units.extend(u),
            RangeResolution::NothingToRun => {}
            RangeResolution::Ambiguous(b) => ambiguous.extend(b),
            refused @ RangeResolution::UnsupportedClientCommand { .. } => return refused,
            // No policy asks here; were one to, nothing runs.
            RangeResolution::Ask { .. } => return RangeResolution::NothingToRun,
        }
    }
    if !ambiguous.is_empty() {
        return RangeResolution::Ambiguous(sorted(ambiguous));
    }
    units.sort_by_key(|u: &UnitSpan| (u.range.start(), u.range.end()));
    units.dedup_by_key(|u| u.range);
    // Two units that share text without being the same range (a selection inside the
    // statement another caret is in) would run part of a statement twice: refused.
    let mut reach = TextSize::from(0);
    let mut shared = Vec::new();
    for u in &units {
        if u.range.start() < reach {
            shared.push(AmbiguousBoundary {
                at: TextRange::new(u.range.start(), reach.min(u.range.end())),
                reason: AmbiguityReason::OverlappingUnits,
            });
        }
        reach = reach.max(u.range.end());
    }
    if !shared.is_empty() {
        return RangeResolution::Ambiguous(sorted(shared));
    }
    let (Some(first), Some(last)) = (units.first(), units.last()) else {
        return RangeResolution::NothingToRun;
    };
    if units.len() > 1 {
        let span = TextRange::new(first.range.start(), last.range.end().max(first.range.end()));
        if let Some(at) = View::new(doc, mode).unsupported_in(span) {
            return RangeResolution::UnsupportedClientCommand { at };
        }
    }
    RangeResolution::Units(units)
}

/// Appends the boundaries of `split` that start inside `strict` (every boundary starts
/// inside the one statement it makes uncertain; `ambiguous` is sorted by start).
fn starting_in(split: &Split, strict: TextRange, out: &mut Vec<AmbiguousBoundary>) {
    let all = &split.ambiguous;
    let from = all.partition_point(|a| a.at.start() < strict.start());
    out.extend(
        all[from..]
            .iter()
            .take_while(|a| a.at.start() < strict.end())
            .copied(),
    );
}

fn sorted(mut b: Vec<AmbiguousBoundary>) -> Vec<AmbiguousBoundary> {
    b.sort_by_key(|a| (a.at.start(), a.at.end(), a.reason as u8));
    b.dedup();
    b
}

/// `at` inside `text`, moved back to a character boundary.
fn clamp(text: &str, at: TextSize) -> TextSize {
    let mut i = usize::from(at).min(text.len());
    while !text.is_char_boundary(i) {
        i -= 1;
    }
    size(i)
}

fn whole(text: &str) -> TextRange {
    TextRange::up_to(size(text.len()))
}

/// A document's statements as the preview draws them (the editor's split), and what `mode`
/// refuses of them.
struct View<'a> {
    doc: &'a DocSnapshot,
    split: &'a Split,
    mode: SplitMode,
}

impl<'a> View<'a> {
    fn new(doc: &'a DocSnapshot, mode: SplitMode) -> Self {
        View {
            doc,
            split: doc.editor_split(),
            mode,
        }
    }

    /// Whether execution may send `s`: `Exact` in the editor's split with no uncertain
    /// boundary inside, and the same certain statement in the execution split.
    fn certain(&self, s: &Stmt) -> bool {
        if !self.split.is_certain(s) {
            return false;
        }
        let exec = self.doc.execution_split();
        let i = exec
            .items
            .partition_point(|it| it.smart().end() < s.strict.start());
        exec.items[i..]
            .iter()
            .take_while(|it| it.smart().start() <= s.strict.start())
            .filter_map(Item::statement)
            .any(|x| x.strict == s.strict && exec.is_certain(x))
    }

    fn stmts(&self) -> Vec<&'a Stmt> {
        self.split.statements().collect()
    }

    /// The first client command inside `span` that Hacivat does not run.
    fn unsupported_in(&self, span: TextRange) -> Option<TextRange> {
        self.split
            .client
            .iter()
            .find(|c| !c.supported && overlaps(c.range, span))
            .map(|c| c.range)
    }

    /// The uncertain boundaries of the statements of `stmts` that are not certain: the ones
    /// inside each, else the ones of the execution statements it overlaps (a heuristic part
    /// of the editor's is a piece of one uncertain execution statement).
    fn boundaries(&self, stmts: &[&Stmt]) -> Vec<AmbiguousBoundary> {
        let mut out = Vec::new();
        for s in stmts {
            if self.certain(s) {
                continue;
            }
            let before = out.len();
            starting_in(self.split, s.strict, &mut out);
            if out.len() == before {
                let exec = self.doc.execution_split();
                let from = exec
                    .items
                    .partition_point(|it| it.smart().end() < s.strict.start());
                for x in exec.items[from..]
                    .iter()
                    .take_while(|it| it.smart().start() <= s.strict.end())
                    .filter_map(Item::statement)
                    .filter(|x| overlaps(x.strict, s.strict))
                {
                    starting_in(exec, x.strict, &mut out);
                }
            }
            if out.len() == before {
                // Uncertain with no boundary listed: still refused, at the statement.
                out.push(AmbiguousBoundary {
                    at: s.strict,
                    reason: AmbiguityReason::UnterminatedConstruct,
                });
            }
        }
        sorted(out)
    }

    /// Why `stmts` do not run, if they do not: an unsupported client command inside `span`
    /// (a run of several statements names its span), or, in execution mode, an uncertain
    /// statement.
    fn refusal(&self, stmts: &[&Stmt], span: Option<TextRange>) -> Option<RangeResolution> {
        if let Some(at) = span.and_then(|s| self.unsupported_in(s)) {
            return Some(RangeResolution::UnsupportedClientCommand { at });
        }
        if self.mode == SplitMode::Execution {
            let b = self.boundaries(stmts);
            if !b.is_empty() {
                return Some(RangeResolution::Ambiguous(b));
            }
        }
        None
    }

    /// `stmts` as units, or why they do not run.
    fn units(&self, stmts: &[&Stmt], span: Option<TextRange>) -> RangeResolution {
        if stmts.is_empty() {
            return RangeResolution::NothingToRun;
        }
        match self.refusal(stmts, span) {
            Some(refused) => refused,
            None => RangeResolution::Units(stmts.iter().map(|s| UnitSpan::of(s)).collect()),
        }
    }

    // ## m4b-demofix-6 (F13): one function for Run and for the preview's carried band.
    /// What a caret at `caret` means (module docs, "The statement at a caret", steps 1 to 4).
    fn at_caret(&self, caret: TextSize) -> AtCaret<'a> {
        if let Some(s) = self.holding(caret) {
            return AtCaret::Statement(s);
        }
        let on_command = self
            .split
            .client
            .iter()
            .find(|c| !c.supported && c.range.contains_inclusive(caret));
        if let Some(c) = on_command {
            return AtCaret::Command(c.range);
        }
        self.trailed(caret)
            .map_or(AtCaret::Outside, AtCaret::Statement)
    }

    /// The statement whose smart range holds `caret` (the earlier one where two touch).
    fn holding(&self, caret: TextSize) -> Option<&'a Stmt> {
        let items = &self.split.items;
        let first = items.partition_point(|it| it.smart().end() < caret);
        items[first..]
            .iter()
            .take_while(|it| it.smart().start() <= caret)
            .find_map(|it| match it {
                Item::Statement(s) if s.smart.contains_inclusive(caret) => Some(s),
                _ => None,
            })
    }

    /// The statement that ends before `caret` on the caret's line, with only spaces or tabs
    /// between them and only white space after the caret on that line.
    fn trailed(&self, caret: TextSize) -> Option<&'a Stmt> {
        let items = &self.split.items;
        let next = items.partition_point(|it| it.smart().end() < caret);
        let Item::Statement(s) = items.get(next.checked_sub(1)?)? else {
            return None;
        };
        let text = self.doc.text();
        let between = text.get(usize::from(s.smart.end())..usize::from(caret))?;
        let rest = &text[usize::from(caret)..];
        let line_rest = rest.split(['\n', '\r']).next().unwrap_or_default();
        let blank = |t: &str| t.chars().all(|c| c == ' ' || c == '\t');
        (blank(between) && line_rest.trim().is_empty()).then_some(s)
    }

    /// The runnable subquery at `caret` inside `stmt`, when an oracle names a valid one.
    // ## m3a-f1-followups (fix round 1, M2): the range gets `UnitKind::Subquery`, never the
    // splitter's `CopyStream`, so a future oracle (M3b) must refuse a range holding the word
    // `COPY` (`hacivat_exec::units`'s `mentions_copy`) or split it again for its head.
    fn subquery(
        &self,
        stmt: &Stmt,
        caret: TextSize,
        subq: Option<&dyn SubqueryOracle>,
    ) -> Option<UnitSpan> {
        let r = subq?.innermost_runnable_subquery(self.doc, stmt, caret)?;
        let text = self.doc.text();
        let valid = !r.is_empty()
            && stmt.strict.contains_range(r)
            && text.is_char_boundary(usize::from(r.start()))
            && text.is_char_boundary(usize::from(r.end()));
        valid.then_some(UnitSpan {
            range: r,
            kind: UnitKind::Subquery,
            key: None,
            title_comment: None,
        })
    }

    // ## m5-t28-fr1 (interim ruling R-M5-79, PO to confirm)
    /// The chooser at the statement `stmts[i]` (HV-EXEC-02), with the innermost runnable
    /// subquery at the caret as a candidate only where it changes nothing else: when the console
    /// remembers the subquery kind (it is then preselected), or when the chooser opens anyway
    /// (first, not preselected). Without either, the caret runs what it runs outside every
    /// subquery: a single statement still runs directly, so crossing a parenthesis never turns
    /// a direct run into a chooser.
    fn ask(
        &self,
        stmts: &[&'a Stmt],
        i: usize,
        caret: TextSize,
        subq: Option<&dyn SubqueryOracle>,
        remembered: Option<CandidateKind>,
    ) -> RangeResolution {
        let executing = self.mode == SplitMode::Execution;
        let run = View {
            mode: SplitMode::Execution,
            ..*self
        };
        if executing && let Some(refused) = run.refusal(&[stmts[i]], None) {
            return refused;
        }
        let sub = self.subquery(stmts[i], caret, subq);
        if remembered == Some(CandidateKind::Subquery) && sub.is_some() {
            return self.ask_with(stmts, i, sub, remembered);
        }
        // The chooser opens anyway: the same chooser with the subquery first (deduplicated as
        // every candidate is: a subquery that is the whole statement stays one entry).
        match self.ask_with(stmts, i, None, remembered) {
            RangeResolution::Ask { .. } if sub.is_some() => {
                self.ask_with(stmts, i, sub, remembered)
            }
            other => other,
        }
    }

    /// The chooser at the statement `stmts[i]` (HV-EXEC-02): candidates in resolve order,
    /// duplicates removed; one candidate runs directly (D-011). `sub`: the subquery candidate.
    fn ask_with(
        &self,
        stmts: &[&'a Stmt],
        i: usize,
        sub: Option<UnitSpan>,
        remembered: Option<CandidateKind>,
    ) -> RangeResolution {
        let text = self.doc.text();
        let stmt = stmts[i];
        // What execution refuses, whichever mode asks.
        let run = View {
            mode: SplitMode::Execution,
            ..*self
        };
        let executing = self.mode == SplitMode::Execution;
        let statement_refused = run.refusal(&[stmt], None);
        if executing && let Some(refused) = statement_refused {
            return refused;
        }
        let units = |s: &[&Stmt]| -> Vec<UnitSpan> { s.iter().map(|s| UnitSpan::of(s)).collect() };
        let mut tried = Vec::with_capacity(5);
        if let Some(u) = sub {
            tried.push((CandidateKind::Subquery, vec![u]));
        }
        tried.push((CandidateKind::Statement, vec![UnitSpan::of(stmt)]));
        tried.push((CandidateKind::LargestOrBatch, vec![UnitSpan::of(stmt)]));
        // From the first statement, "from the caret" is the whole script.
        let from_caret = TextRange::new(stmt.smart.start(), whole(text).end());
        if i > 0 {
            tried.push((CandidateKind::FromCaret, units(&stmts[i..])));
        }
        tried.push((CandidateKind::WholeScript, units(stmts)));
        let kept = dedupe(tried);
        let kinds: Vec<CandidateKind> = kept.iter().map(|(k, _)| *k).collect();
        let chosen = kinds[preselect(&kinds, remembered)];
        // Why execution would not run each candidate. Only a run of several statements can
        // be refused here: the statement at the caret was asked above.
        let refusal = |kind: CandidateKind| match kind {
            CandidateKind::FromCaret => run.refusal(&stmts[i..], Some(from_caret)),
            CandidateKind::WholeScript => run.refusal(stmts, Some(whole(text))),
            _ => None,
        };
        // The candidate the chooser would open on does not run: Run says why, and never
        // runs a smaller range in its place. The preview says so too for a client command;
        // an uncertain range it returns, to be drawn as uncertain.
        let chosen_refused = refusal(chosen);
        match &chosen_refused {
            Some(refused) if executing => return refused.clone(),
            Some(refused @ RangeResolution::UnsupportedClientCommand { .. }) => {
                return refused.clone();
            }
            _ => {}
        }
        // Where Run will run or ask, the preview offers exactly what Run offers: a candidate
        // execution refuses is left out in both modes, so a chooser is never previewed over
        // an immediate run. Where Run will refuse (an uncertain statement at the caret, an
        // uncertain range to open on), the preview keeps the uncertain candidates to draw.
        let runs = statement_refused.is_none() && chosen_refused.is_none();
        let offered = |kind: CandidateKind| match refusal(kind) {
            None => true,
            Some(RangeResolution::UnsupportedClientCommand { .. }) => false,
            Some(_) => !runs,
        };
        let mut candidates: Vec<Candidate> = kept
            .into_iter()
            .filter(|(kind, _)| offered(*kind))
            .map(|(kind, units)| Candidate {
                kind,
                label: label_for(text, &units),
                units,
            })
            .collect();
        if candidates.len() == 1 {
            return RangeResolution::Units(candidates.remove(0).units);
        }
        RangeResolution::Ask {
            preselect: candidates
                .iter()
                .position(|c| c.kind == chosen)
                .unwrap_or(0),
            candidates,
        }
    }
}

// ## m4b-demofix-6 (F13)
/// What a caret means (`View::at_caret`).
enum AtCaret<'a> {
    /// The statement it is in, or that it trails on its line (steps 1 and 3).
    Statement(&'a Stmt),
    /// An unsupported client command (step 2).
    Command(TextRange),
    /// Outside every statement: the outside policy decides (step 4).
    Outside,
}

// ## m4b-demofix-6 (F13)
/// The statement a caret at `caret` means (module docs, "The statement at a caret": the
/// statement whose smart range holds it, ends included, or the one it trails on its line), as
/// its smart range, how it ends and the delimiter at its end; `None` on an unsupported client
/// command or outside every statement. [`resolve`]
/// decides by this same rule, so every caret this range holds (but its start where another
/// statement ends: the earlier one is meant), and every caret after its end with only spaces
/// or tabs between and only white space after the caret on its line, is a caret where Run
/// means this statement (the Run preview carries its band over them).
pub fn caret_statement(doc: &DocSnapshot, caret: TextSize) -> Option<CaretStatement> {
    let view = View::new(doc, SplitMode::Editor);
    let s = match view.at_caret(clamp(doc.text(), caret)) {
        AtCaret::Statement(s) => s,
        AtCaret::Command(_) | AtCaret::Outside => return None,
    };
    Some(CaretStatement {
        smart: s.smart,
        end: statement_end(doc, s, view.certain(s)),
        delimiter: doc.split_start_at(s.smart.end()).delimiter,
    })
}

// ## m4b-demofix-6 fix round 1 (I1, I2)
/// The statement a caret means ([`caret_statement`]): its smart range, how it ends, and the
/// client delimiter in force at its end.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CaretStatement {
    pub smart: TextRange,
    pub end: StatementEnd,
    /// The client delimiter at its end (`None`: `;`).
    pub delimiter: Option<std::sync::Arc<str>>,
}

// ## m4b-demofix-6 fix round 1 (I1, I2)
/// What text typed right at the end of a statement's smart range is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatementEnd {
    /// It ends with its terminator, a block comment or anything else: text typed there is not
    /// in it.
    Closed,
    /// No terminator and nothing after its strict range. `quote: None`: its boundaries are
    /// certain, and words typed there continue it. `quote`: whatever its certainty, it ends
    /// inside an unterminated `'`, `"` or `` ` `` quoted token on the text's last line,
    /// running to the end of the text, so what is typed there is inside that quote.
    Open { quote: Option<char> },
    /// It ends with a line comment (after its terminator, or with none): anything typed there
    /// up to a line break is in the comment.
    LineComment,
}

/// How `s` ends (`StatementEnd`), from the document's tokens. Only a `certain` statement is
/// open to words: where a boundary is a guess (a block, a missing `;`), what typed text does to
/// it is not known, so it is closed. One that ends inside an unterminated plain quote runs to
/// the end of the text whatever its certainty: what is typed there is in the quote.
fn statement_end(doc: &DocSnapshot, s: &Stmt, certain: bool) -> StatementEnd {
    let lexed = doc.lexed();
    let end = s.smart.end();
    let last = (end > TextSize::from(0))
        .then(|| lexed.token_at(end - TextSize::from(1)))
        .flatten()
        .filter(|&i| lexed.range(i).end() == end);
    let Some(last) = last else {
        return StatementEnd::Closed;
    };
    let kind = lexed.kind(last);
    if kind == sql_lexer::TokenKind::LineComment {
        return StatementEnd::LineComment;
    }
    if s.terminator.is_some() || s.smart.end() != s.strict.end() {
        return StatementEnd::Closed;
    }
    if !lexed
        .flags(last)
        .contains(sql_lexer::TokenFlags::UNTERMINATED)
    {
        return if certain {
            StatementEnd::Open { quote: None }
        } else {
            StatementEnd::Closed
        };
    }
    // Only a plain quote on the text's last line, running to its end (one with a line break
    // in it is recovered at a line's end); an escape string, a dollar quote or a comment is
    // not followed.
    let token = &doc.text()[usize::from(lexed.range(last).start())..];
    if usize::from(end) != doc.text().len() || token.contains(['\n', '\r']) {
        return StatementEnd::Closed;
    }
    let first = token.chars().next();
    match (kind, first) {
        (
            sql_lexer::TokenKind::String | sql_lexer::TokenKind::QuotedIdent,
            Some(q @ ('\'' | '"' | '`')),
        ) => StatementEnd::Open { quote: Some(q) },
        _ => StatementEnd::Closed,
    }
}

fn caret(
    doc: &DocSnapshot,
    caret: TextSize,
    policy: &ExecPolicy,
    mode: SplitMode,
    subq: Option<&dyn SubqueryOracle>,
    remembered: Option<CandidateKind>,
) -> RangeResolution {
    let view = View::new(doc, mode);
    let text = doc.text();
    let caret = clamp(text, caret);
    let stmts = view.stmts();

    let stmt = match view.at_caret(caret) {
        AtCaret::Statement(s) => Some(s),
        AtCaret::Command(at) => return RangeResolution::UnsupportedClientCommand { at },
        AtCaret::Outside => None,
    };

    let Some(stmt) = stmt else {
        return match policy.outside {
            OutsidePolicy::Nothing => RangeResolution::NothingToRun,
            OutsidePolicy::WholeScript => view.units(&stmts, Some(whole(text))),
            OutsidePolicy::EverythingBelow => {
                let from = stmts.partition_point(|s| s.strict.start() < caret);
                let span = TextRange::new(caret, whole(text).end());
                view.units(&stmts[from..], Some(span))
            }
        };
    };
    let i = stmts.partition_point(|s| s.strict.start() < stmt.strict.start());
    match policy.inside {
        InsidePolicy::Ask => view.ask(&stmts, i, caret, subq, remembered),
        InsidePolicy::SmallestSubqueryOrStatement => {
            match (
                view.refusal(&[stmt], None),
                view.subquery(stmt, caret, subq),
            ) {
                (Some(refused), _) => refused,
                (None, Some(unit)) => RangeResolution::Units(vec![unit]),
                (None, None) => view.units(&[stmt], None),
            }
        }
        InsidePolicy::SmallestStatement
        | InsidePolicy::LargestStatement
        | InsidePolicy::LargestStatementOrBatch => view.units(&[stmt], None),
        InsidePolicy::WholeScript => view.units(&stmts, Some(whole(text))),
        InsidePolicy::EverythingFromCaret => {
            let span = TextRange::new(stmt.smart.start(), whole(text).end());
            view.units(&stmts[i..], Some(span))
        }
    }
}

fn selection(doc: &DocSnapshot, r: TextRange, policy: &ExecPolicy) -> RangeResolution {
    let text = doc.text();
    let end = size(text.len());
    let r = TextRange::new(r.start().min(end), r.end().min(end));
    // A selection that splits a character is no text: nothing runs.
    let Some(piece) = text.get(usize::from(r.start())..usize::from(r.end())) else {
        return RangeResolution::NothingToRun;
    };
    if piece.trim().is_empty() {
        return RangeResolution::NothingToRun;
    }
    match policy.selection {
        SelectionPolicy::AsSeparate => separate(doc, r),
        SelectionPolicy::AsOne => verbatim(doc, r),
        SelectionPolicy::SmartExpand => {
            // Like every selection, read through execution's split in both modes: a
            // selection has one answer, and it never holds a heuristic statement.
            let view = View::new(doc, SplitMode::Execution);
            let stmts = view.stmts();
            let a = stmts.partition_point(|s| s.strict.end() <= r.start());
            let b = stmts.partition_point(|s| s.strict.start() < r.end());
            if b.saturating_sub(a) >= 2 {
                let span = TextRange::new(stmts[a].smart.start(), stmts[b - 1].smart.end());
                view.units(&stmts[a..b], Some(span))
            } else {
                verbatim(doc, r)
            }
        }
    }
}

fn shifted(b: &[AmbiguousBoundary], by: TextSize) -> Vec<AmbiguousBoundary> {
    b.iter()
        .map(|a| AmbiguousBoundary {
            at: a.at + by,
            ..*a
        })
        .collect()
}

fn refused_at(at: TextRange) -> RangeResolution {
    RangeResolution::Ambiguous(vec![AmbiguousBoundary {
        at,
        reason: AmbiguityReason::UnterminatedConstruct,
    }])
}

/// The selection `r` as separate statements (D-011), split from the state at its start.
fn separate(doc: &DocSnapshot, r: TextRange) -> RangeResolution {
    // Inside a client command's line the text is that command's argument, not SQL.
    let inside = |c: &&ClientSegment| c.range.start() < r.start() && r.start() < c.range.end();
    if let Some(c) = doc.editor_split().client.iter().find(inside) {
        return RangeResolution::UnsupportedClientCommand { at: c.range };
    }
    // The server reads what is sent from a clean state, so the selection's ends must fall
    // between the document's tokens, and it must not reach `COPY` rows from inside their
    // statement. `split_selection` marks such cuts itself; this refusal does not depend on it.
    let split = match doc.split_selection_checked(r, SplitMode::Execution) {
        Ok(split) => split,
        Err(cuts) => return RangeResolution::Ambiguous(cuts),
    };
    if let Some(c) = split.client.iter().find(|c| !c.supported) {
        return RangeResolution::UnsupportedClientCommand { at: c.range };
    }
    if !split.ambiguous.is_empty() {
        return RangeResolution::Ambiguous(split.ambiguous.clone());
    }
    let stmts: Vec<&Stmt> = split.statements().collect();
    if let Some(s) = stmts.iter().find(|s| !split.is_certain(s)) {
        return refused_at(s.strict);
    }
    if stmts.is_empty() {
        return RangeResolution::NothingToRun;
    }
    RangeResolution::Units(stmts.iter().map(|s| UnitSpan::of(s)).collect())
}

/// The selection `r` as one unit sent as written: its text without the outer white space,
/// when that text read alone is certain and holds nothing a server cannot take.
fn verbatim(doc: &DocSnapshot, r: TextRange) -> RangeResolution {
    // The part of a comment at either end is trivia in the document and is not sent: read
    // alone, the rest of a `/* … */` would be code, and its quotes would pair with the
    // quotes after it.
    let r = doc.without_comment_parts(r);
    let piece = &doc.text()[r];
    let lead = piece.len() - piece.trim_start().len();
    let trimmed = piece.trim();
    let by = r.start() + size(lead);
    let range = TextRange::at(by, size(trimmed.len()));
    // Sent as written it must still be what the document shows: no token cut at either end,
    // no `COPY` rows reached from inside their statement.
    let cuts = doc.selection_cuts(range);
    if !cuts.is_empty() {
        return RangeResolution::Ambiguous(cuts);
    }
    // The document's `COPY` rows are data whatever the text reads as alone, and wherever
    // their `COPY` statement is.
    if let Some((_, d)) = doc.copy_overlapping(range) {
        return RangeResolution::UnsupportedClientCommand { at: d.rows };
    }
    let clean = SplitStart {
        lex: LexState::Initial,
        delimiter: doc.split_start_at(by).delimiter,
    };
    let alone = split_from(
        trimmed,
        doc.ctx(),
        doc.flavor(),
        SplitMode::Execution,
        &clean,
    );
    // Sent as written, a client command or COPY data would reach the server as SQL.
    if let Some(c) = alone.client.first() {
        return RangeResolution::UnsupportedClientCommand { at: c.range + by };
    }
    if let Some((s, data)) = alone.statements().find_map(|s| s.copy_data.map(|d| (s, d))) {
        return RangeResolution::UnsupportedClientCommand {
            at: TextRange::new(s.strict.start(), data.rows.end().max(s.strict.end())) + by,
        };
    }
    if !alone.ambiguous.is_empty() {
        return RangeResolution::Ambiguous(shifted(&alone.ambiguous, by));
    }
    if let Some(s) = alone.statements().find(|s| !alone.is_certain(s)) {
        return refused_at(s.strict + by);
    }
    if trimmed.is_empty() || alone.statements().next().is_none() {
        return RangeResolution::NothingToRun;
    }
    RangeResolution::Units(vec![UnitSpan {
        range,
        kind: UnitKind::Verbatim,
        key: None,
        title_comment: None,
    }])
}
