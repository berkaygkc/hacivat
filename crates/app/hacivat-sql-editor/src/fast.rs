// ## m4b-demofix-6 fix round 2 (controller ruling R-DF-11); fix round 3
//! The same-frame Run preview (PO demo F13): a document no longer than [`FAST_PREVIEW_CAP`]
//! keeps a second `SqlDocument` on the UI thread, so the Run preview of the version just typed
//! is ready before its frame paints: no gap for the band to carry across. A named exception to
//! R-M3-22 ("nothing lexed on the UI thread"), for the preview only, bounded by the cap and by
//! a time budget, with the worker path as its fallback (ADR 0007, R-M3-22 and F13 round 2).
//!
//! **The same answer as Run.** It is the worker's own code: `SqlDocument::apply` with the
//! commit's edits (the incremental relex and resplit, which answers exactly as a document built
//! from the new text; `the_copy_equals_a_fresh_build` below), or a fresh document, then
//! `preview_with`, the function the worker's analysis is asked through.
//!
//! **When it is built.** Lazily ([`FastState::ensure`]): when the editor asks for the version
//! it has, never on `open` (restoring tabs lexes nothing). Each later commit applies its edits
//! to the copy ([`FastState::change`]); a version gap, a new SQL context, or a text that no
//! longer matches the editor's drops it, and the next ask builds it afresh.
//!
//! **Bounds** (measured by `same_frame_cost` below; ADR 0007 F13 round 2 holds the figures):
//! - [`FAST_PREVIEW_CAP`]: a longer text keeps the 50 ms ask and the carried band.
//! - [`FAST_BUDGET`]: a commit whose update and build (together: a slow failed update and its
//!   rebuild are one strike) take longer, twice in a row, or two keyboard selection previews
//!   in a row over it, demote the document to the timer path (a slow machine, a shape the
//!   measurements missed). A demoted document tries again after [`RETRY_COMMITS`] commits or
//!   [`RETRY_AFTER`], when its text has been over the cap, or when it is opened again
//!   (fix round 4).
//! - A contained panic (as on the worker) disables the copy until the document is opened
//!   again or its SQL context changes: no rebuild and no panic per keystroke.

use std::time::{Duration, Instant};

use hacivat_text::{ChangeDesc, TextBuffer};
use sql_dialect::{ClientFlavor, DialectCtx};
use sql_split::{DocSnapshot, SqlDocument};
use sql_text::{TextEdit, TextRange, TextSize};

use crate::chunks::RopeChunks;
use crate::worker::{Faults, contained};

/// The longest document (bytes) whose Run preview is computed on the UI thread.
pub const FAST_PREVIEW_CAP: usize = 6 * 1024;

/// The longest an update or a build of the copy may take (R-M3-9's keystroke budget) before
/// the document is demoted on the second time in a row.
pub const FAST_BUDGET: Duration = Duration::from_millis(2);

// ## m4b-demofix-6 fix round 4 (m2)
/// A demoted document tries the copy again after this many commits...
pub const RETRY_COMMITS: u32 = 50;
/// ...or this long after it was demoted, whichever comes first.
pub const RETRY_AFTER: Duration = Duration::from_secs(10);

/// What the copy is analysed under: the service's context generation, dialect and flavor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Under {
    pub generation: u64,
    pub ctx: DialectCtx,
    pub flavor: ClientFlavor,
}

/// The UI-thread copy at `version`, under `under`.
pub(crate) struct Fast {
    version: u64,
    under: Under,
    snap: DocSnapshot,
    doc: SqlDocument,
}

/// One document's same-frame state.
#[derive(Default)]
pub(crate) struct FastState {
    // ## m5-t00a fix round 1 (I2): one copy per reading, the console's context first, then
    // each other reading of an unknown context's modes (none: nothing built). They are built,
    // updated, dropped and timed together: a commit's budget counts them all.
    copies: Vec<Fast>,
    /// The editor's text at its version: the lazy build reads it.
    text: Option<(u64, TextBuffer)>,
    /// Strikes in a row: commits (or keyboard selection previews) over the budget.
    slow: u8,
    /// The commit whose work is being timed: its version, the time spent on it so far, and
    /// whether it has struck already (fix round 4, m2: one strike per commit).
    spent: Option<(u64, Duration, bool)>,
    /// Demoted to the timer path (fix round 3, I2): since when, and commits since.
    demoted: Option<(Instant, u32)>,
    /// Disabled after a contained panic (fix round 3, M5).
    disabled: bool,
}

impl FastState {
    /// A document opened (or opened again): nothing built, nothing demoted.
    pub fn open(&mut self, version: u64, buffer: &TextBuffer) {
        *self = FastState {
            text: Some((version, buffer.clone())),
            ..FastState::default()
        };
    }

    /// A new SQL context: the copy goes (the next ask builds it under the new one), and a
    /// copy disabled by a panic is tried again.
    pub fn recontext(&mut self) {
        self.copies.clear();
        self.disabled = false;
        self.slow = 0;
        self.spent = None;
    }

    /// The document is closed.
    pub fn close(&mut self) {
        *self = FastState::default();
    }

    /// Whether the editor's version may be answered at once (the copy is there or can be
    /// built now).
    pub fn ready(&self, version: u64) -> bool {
        self.allowed() && self.text.as_ref().is_some_and(|(v, _)| *v == version)
    }

    fn allowed(&self) -> bool {
        !self.disabled
            && self.demoted.is_none()
            && self
                .text
                .as_ref()
                .is_some_and(|(_, b)| b.len_bytes() <= FAST_PREVIEW_CAP)
    }

    /// A commit made `version` (`buffer`) with `desc`: the copy, when it is at the version
    /// before under `under`, takes the edits; otherwise it goes (built again on the next ask).
    /// ## m5-t00a fix round 1 (I2): the service uses [`Self::change_all`]; the copy's own
    /// tests drive one reading.
    #[cfg(test)]
    pub fn change(
        &mut self,
        version: u64,
        buffer: &TextBuffer,
        desc: &ChangeDesc,
        under: Under,
        faults: &Faults,
        budget: Duration,
    ) {
        self.change_all(version, buffer, desc, &[under], faults, budget);
    }

    // ## m5-t00a fix round 1 (I2)
    /// [`Self::change`] for the copies under `unders` (the context first, then each other
    /// reading): all of them take the edits, timed together, or all go.
    pub fn change_all(
        &mut self,
        version: u64,
        buffer: &TextBuffer,
        desc: &ChangeDesc,
        unders: &[Under],
        faults: &Faults,
        budget: Duration,
    ) {
        self.text = Some((version, buffer.clone()));
        if buffer.len_bytes() > FAST_PREVIEW_CAP {
            // Over the cap: the timer path; a demotion ends here.
            self.copies.clear();
            self.demoted = None;
            self.slow = 0;
            self.spent = None;
            return;
        }
        // ## m4b-demofix-6 fix round 4 (m2): a demotion is tried again after a while.
        if let Some((since, commits)) = self.demoted.as_mut() {
            *commits += 1;
            if *commits >= RETRY_COMMITS || since.elapsed() >= RETRY_AFTER {
                self.demoted = None;
                self.slow = 0;
                self.spent = None;
            }
        }
        let copies = std::mem::take(&mut self.copies);
        let fits = !copies.is_empty()
            && copies.len() == unders.len()
            && copies
                .iter()
                .zip(unders)
                .all(|(f, u)| f.version + 1 == version && f.under == *u);
        if !self.allowed() || !fits {
            return;
        }
        let started = Instant::now();
        let out = contained(faults, move || {
            copies
                .into_iter()
                .map(|f| applied(f, version, buffer, desc))
                .collect::<Option<Vec<Fast>>>()
        });
        self.settle(out, Some(version), started, budget);
    }

    /// The copy at `version` under `under`, built now when it is not there (lazily).
    #[cfg(test)]
    pub fn ensure(
        &mut self,
        version: u64,
        under: Under,
        faults: &Faults,
        budget: Duration,
    ) -> Option<&DocSnapshot> {
        if !self.ensure_all(version, &[under], faults, budget) {
            return None;
        }
        self.copies.first().map(|f| &f.snap)
    }

    // ## m5-t00a fix round 1 (I2)
    /// [`Self::ensure`] for the copies under `unders` (the context first, then each other
    /// reading), built together when they are not all there; whether they are there now.
    pub fn ensure_all(
        &mut self,
        version: u64,
        unders: &[Under],
        faults: &Faults,
        budget: Duration,
    ) -> bool {
        if !self.ready(version) {
            return false;
        }
        let current = self.copies.len() == unders.len()
            && self
                .copies
                .iter()
                .zip(unders)
                .all(|(f, u)| f.version == version && f.under == *u);
        if !current {
            let Some(buffer) = self.text.as_ref().map(|(_, b)| b.clone()) else {
                return false;
            };
            let started = Instant::now();
            let out = contained(faults, || {
                Some(
                    unders
                        .iter()
                        .map(|u| built(version, &buffer, *u))
                        .collect::<Vec<_>>(),
                )
            });
            self.settle(out, Some(version), started, budget);
        }
        !self.copies.is_empty()
    }

    // ## m5-t00a fix round 1 (I2)
    /// The copies' snapshots (the context first), as the last `ensure_all` left them.
    pub fn snapshots(&self) -> Vec<DocSnapshot> {
        self.copies.iter().map(|f| f.snap.clone()).collect()
    }

    /// Keeps what an update or a build of commit `version` gave, and counts it against the
    /// budget.
    fn settle(
        &mut self,
        out: Option<Option<Vec<Fast>>>,
        version: Option<u64>,
        started: Instant,
        budget: Duration,
    ) {
        let elapsed = started.elapsed();
        match out {
            None => {
                // A contained panic: no copy until the document is opened again or its
                // context changes.
                self.disabled = true;
                self.copies.clear();
            }
            Some(copies) => {
                self.copies = copies.unwrap_or_default();
                self.note(version, elapsed, budget);
            }
        }
    }

    // ## m4b-demofix-6 fix round 4 (I, m2)
    /// A keyboard selection's preview answered from the copy took `elapsed`: it counts against
    /// the budget like a commit.
    pub fn note_selection(&mut self, elapsed: Duration, budget: Duration) {
        self.note(None, elapsed, budget);
    }

    /// Counts `elapsed` of commit `version` (`None`: a selection preview, on its own): a
    /// commit strikes once, when its work so far first goes over `budget`; a commit or a
    /// preview under it ends the run of strikes. Two strikes in a row demote the document.
    fn note(&mut self, version: Option<u64>, elapsed: Duration, budget: Duration) {
        let strike = match version {
            None => elapsed > budget,
            Some(v) => {
                if self.spent.is_none_or(|(at, _, _)| at != v) {
                    // A new commit: the one before, under the budget, ends the run.
                    if self.spent.is_some_and(|(_, _, struck)| !struck) {
                        self.slow = 0;
                    }
                    self.spent = Some((v, Duration::ZERO, false));
                }
                let Some((_, spent, struck)) = self.spent.as_mut() else {
                    return;
                };
                *spent += elapsed;
                let first = *spent > budget && !*struck;
                *struck |= first;
                if !first && !*struck {
                    self.slow = 0;
                }
                first
            }
        };
        if version.is_none() && !strike {
            self.slow = 0;
        }
        if strike {
            self.slow = self.slow.saturating_add(1);
            if self.slow >= 2 {
                self.demoted = Some((Instant::now(), 0));
                self.copies.clear();
            }
        }
    }
}

/// `f` with the commit's edits applied, at `version`: `None` (built again on the next ask)
/// when they do not apply, or its text then differs from the editor's (fix round 3, M4).
fn applied(f: Fast, version: u64, buffer: &TextBuffer, desc: &ChangeDesc) -> Option<Fast> {
    let Fast {
        under, snap, doc, ..
    } = f;
    // The old snapshot shares the lexing: dropped first, so the relex does not copy it
    // (fix round 3, M3).
    drop(snap);
    let mut doc = doc;
    doc.apply(&edits(desc, buffer)).ok()?;
    if !same_text(doc.text(), buffer) {
        return None;
    }
    Some(finish(doc, version, under))
}

/// A fresh copy of `buffer`.
fn built(version: u64, buffer: &TextBuffer, under: Under) -> Fast {
    let doc = SqlDocument::from_chunks(&RopeChunks(buffer.clone()), under.ctx, under.flavor);
    finish(doc, version, under)
}

fn finish(doc: SqlDocument, version: u64, under: Under) -> Fast {
    let snap = doc.snapshot();
    // Computed here, once, as on the worker: the preview resolves in execution mode.
    let _ = snap.execution_split();
    Fast {
        version,
        under,
        snap,
        doc,
    }
}

/// Whether `text` is `buffer`'s text, read chunk by chunk.
fn same_text(text: &str, buffer: &TextBuffer) -> bool {
    if text.len() != buffer.len_bytes() {
        return false;
    }
    let mut at = 0;
    buffer.chunks_in(0..buffer.len_bytes()).all(|c| {
        let ok = text.as_bytes().get(at..at + c.len()) == Some(c.as_bytes());
        at += c.len();
        ok
    })
}

/// The commit's edits as `SqlDocument::apply` takes them, each against the text the ones
/// before it left: where an edit starts in that text is where it starts in the new one.
fn edits(desc: &ChangeDesc, buffer: &TextBuffer) -> Vec<TextEdit> {
    desc.replaced()
        .map(|(old, new)| TextEdit {
            delete: TextRange::new(size(new.start), size(new.start + old.len())),
            insert: buffer.slice(new).into_owned(),
        })
        .collect()
}

fn size(n: usize) -> TextSize {
    TextSize::from(u32::try_from(n).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use hacivat_text::ChangeSet;
    use proptest::prelude::*;
    use sql_dialect::DialectId;

    use super::*;

    /// No budget: a test that asserts the copy is there never sees it demoted by a slow
    /// machine (fix round 4, m3); only the demotion tests set one.
    const NO_BUDGET: Duration = Duration::MAX;

    fn pg() -> Under {
        Under {
            generation: 1,
            ctx: DialectCtx::new(DialectId::Postgres, None),
            flavor: ClientFlavor::Psql,
        }
    }

    fn mysql() -> Under {
        Under {
            generation: 1,
            ctx: DialectCtx::new(DialectId::MySql, None),
            flavor: ClientFlavor::MySqlCli,
        }
    }

    /// `state` at version 1 over `text`, built.
    fn state(text: &str, under: Under) -> FastState {
        let mut s = FastState::default();
        s.open(1, &TextBuffer::from_str(text));
        assert!(s.ensure(1, under, &Faults::default(), NO_BUDGET).is_some());
        s
    }

    /// Applies `edits` (old-text ranges, ascending) to `buffer` as one commit.
    fn commit(
        buffer: &TextBuffer,
        edits: &[(std::ops::Range<usize>, &str)],
    ) -> (TextBuffer, ChangeDesc) {
        let cs = ChangeSet::from_edits(
            buffer.len_bytes(),
            edits.iter().map(|(r, t)| (r.clone(), Arc::<str>::from(*t))),
        )
        .expect("the edits fit");
        let mut b = buffer.clone();
        cs.apply(&mut b);
        (b, cs.desc())
    }

    fn assert_fresh(s: &mut FastState, version: u64, under: Under, what: &str) {
        let text = s.text.as_ref().unwrap().1.to_string_with_bom();
        let snap = s
            .ensure(version, under, &Faults::default(), NO_BUDGET)
            .expect("a copy")
            .clone();
        let fresh = SqlDocument::new(text.clone(), under.ctx, under.flavor).snapshot();
        assert_eq!(snap.text(), text.as_str(), "{what}");
        assert_eq!(snap.lexed(), fresh.lexed(), "{what}");
        assert_eq!(snap.editor_split(), fresh.editor_split(), "{what}");
        assert_eq!(snap.execution_split(), fresh.execution_split(), "{what}");
    }

    const PIECES: &[&str] = &[
        "SELECT 1;",
        "'",
        "\"",
        ";",
        " ",
        "\n",
        "\t",
        "\r\n",
        "--",
        "/*",
        "*/",
        "$$",
        "$f$",
        "BEGIN ",
        "END ",
        "(",
        ")",
        "x",
        "\\set y 2\n",
        "COPY t FROM STDIN;\n",
        "\\.\n",
        "DELIMITER //\n",
        "//",
        "DELIMITER ;\n",
        "İ",
        "#",
    ];

    fn texts() -> impl Strategy<Value = String> {
        proptest::collection::vec(0..PIECES.len(), 0..14)
            .prop_map(|ix| ix.iter().map(|&i| PIECES[i]).collect())
    }

    /// Up to three edits of one commit: (where, how many bytes deleted, what is inserted).
    fn changes() -> impl Strategy<Value = Vec<(u16, u8, usize)>> {
        proptest::collection::vec((any::<u16>(), 0u8..6, 0..PIECES.len()), 1..4)
    }

    /// Non-overlapping, ascending edits on character boundaries of `text`.
    fn place(text: &str, raw: &[(u16, u8, usize)]) -> Vec<(std::ops::Range<usize>, &'static str)> {
        let mut at: Vec<(usize, usize, &str)> = raw
            .iter()
            .map(|&(f, del, i)| {
                let mut a = text.len() * usize::from(f) / usize::from(u16::MAX);
                while !text.is_char_boundary(a) {
                    a -= 1;
                }
                let mut b = (a + usize::from(del)).min(text.len());
                while !text.is_char_boundary(b) {
                    b -= 1;
                }
                (a, b, PIECES[i])
            })
            .collect();
        at.sort_by_key(|&(a, b, _)| (a, b));
        let mut out: Vec<(std::ops::Range<usize>, &str)> = Vec::new();
        for (a, b, t) in at {
            let floor = out.last().map_or(0, |(r, _)| r.end);
            if a < floor || (a == floor && !out.is_empty()) {
                continue;
            }
            out.push((a..b, t));
        }
        out
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(
            std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(256)
        ))]

        /// ## m4b-demofix-6 fix round 3 (M6): the copy brought through random commits of
        /// several edits (terminators, quotes, comments, dollar quotes, client commands,
        /// `COPY` data, `DELIMITER`) answers exactly as a document built from the new text.
        #[test]
        fn the_copy_equals_a_fresh_build(
            text in texts(),
            commits in proptest::collection::vec(changes(), 1..4),
            mysql_rules in any::<bool>(),
        ) {
            let under = if mysql_rules { mysql() } else { pg() };
            let mut s = state(&text, under);
            let mut buffer = TextBuffer::from_str(&text);
            for (i, raw) in commits.iter().enumerate() {
                let current = buffer.to_string_with_bom();
                let edits = place(&current, raw);
                let (next, desc) = commit(&buffer, &edits);
                let version = 2 + i as u64;
                s.change(version, &next, &desc, under, &Faults::default(), NO_BUDGET);
                prop_assert!(s.copies.first().is_some_and(|f| f.version == version), "applied");
                buffer = next;
                assert_fresh(&mut s, version, under, &format!("{current:?} {edits:?}"));
            }
        }
    }

    /// A gap, a new context, a text that does not match: the copy goes and the next ask
    /// builds it afresh. Over the cap nothing is built; a panic disables it until `recontext`;
    /// two slow commits in a row demote the document until its text has been over the cap,
    /// or it tries again after `RETRY_COMMITS` commits (fix round 4, m2); a slow failed update
    /// and its rebuild are one strike; slow keyboard selection previews strike too.
    #[test]
    fn the_copy_goes_and_comes_back_when_it_must() {
        let faults = Faults::default();
        let mut s = state("SELECT 1;", pg());
        let b1 = TextBuffer::from_str("SELECT 1;");
        let (b2, d2) = commit(&b1, &[(9..9, " SELECT 2;")]);
        // A gap: version 3 after 1.
        s.change(3, &b2, &d2, pg(), &faults, NO_BUDGET);
        assert!(s.copies.is_empty());
        assert_fresh(&mut s, 3, pg(), "after a gap");
        // Another context.
        s.change(
            4,
            &b2,
            &ChangeSet::identity(b2.len_bytes()).desc(),
            mysql(),
            &faults,
            NO_BUDGET,
        );
        assert!(s.copies.is_empty());
        assert_fresh(&mut s, 4, mysql(), "another context");
        // Over the cap, then back under it.
        let big = TextBuffer::from_str(&"SELECT 1;\n".repeat(FAST_PREVIEW_CAP / 10 + 1));
        let (_, d) = commit(&b2, &[(0..b2.len_bytes(), "")]);
        s.change(5, &big, &d, pg(), &faults, NO_BUDGET);
        assert!(!s.ready(5) && s.ensure(5, pg(), &faults, NO_BUDGET).is_none());
        s.change(6, &b1, &d, pg(), &faults, NO_BUDGET);
        assert!(s.ready(6));
        assert_fresh(&mut s, 6, pg(), "back under the cap");
        // A panic: disabled until the context changes.
        faults
            .inject
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let (b7, d7) = commit(&b1, &[(9..9, " ")]);
        s.change(7, &b7, &d7, pg(), &faults, NO_BUDGET);
        assert!(s.disabled && !s.ready(7));
        let (b8, d8) = commit(&b7, &[(10..10, "x")]);
        s.change(8, &b8, &d8, pg(), &faults, NO_BUDGET);
        assert!(
            s.copies.is_empty() && !s.ready(8),
            "no rebuild per keystroke"
        );
        s.recontext();
        assert_fresh(&mut s, 8, pg(), "tried again under a new context");
        // Slow twice in a row: demoted until the text has been over the cap.
        let (b9, d9) = commit(&b8, &[(11..11, "y")]);
        s.change(9, &b9, &d9, pg(), &faults, Duration::ZERO);
        assert!(s.ready(9), "once is not demoted");
        let (b10, d10) = commit(&b9, &[(12..12, "z")]);
        s.change(10, &b10, &d10, pg(), &faults, Duration::ZERO);
        assert!(!s.ready(10), "twice in a row is");
        let (b11, d11) = commit(&b10, &[(13..13, "w")]);
        s.change(11, &b11, &d11, pg(), &faults, NO_BUDGET);
        assert!(!s.ready(11), "still, under the cap");
        s.change(12, &big, &d, pg(), &faults, NO_BUDGET);
        s.change(13, &b1, &d, pg(), &faults, NO_BUDGET);
        assert!(s.ready(13), "after the text has been over the cap");
        // Demoted again, then tried again after enough commits.
        assert_fresh(&mut s, 13, pg(), "built");
        let mut buffer = b1.clone();
        let mut version = 13;
        let mut type_x = |s: &mut FastState, budget: Duration| {
            let at = buffer.len_bytes();
            let (next, desc) = commit(&buffer, &[(at..at, "x")]);
            version += 1;
            s.change(version, &next, &desc, pg(), &faults, budget);
            buffer = next;
            version
        };
        type_x(&mut s, Duration::ZERO);
        let v = type_x(&mut s, Duration::ZERO);
        assert!(!s.ready(v), "demoted");
        for _ in 1..RETRY_COMMITS {
            let v = type_x(&mut s, NO_BUDGET);
            assert!(!s.ready(v), "not yet");
        }
        let v = type_x(&mut s, NO_BUDGET);
        assert!(s.ready(v), "tried again");
        assert!(s.ensure(v, pg(), &faults, NO_BUDGET).is_some());
        // One commit, one strike: a slow update and a slow rebuild of the same version.
        s.slow = 0;
        s.note(Some(v + 1), Duration::from_millis(5), FAST_BUDGET);
        s.note(Some(v + 1), Duration::from_millis(5), FAST_BUDGET);
        assert_eq!((s.slow, s.demoted.is_some()), (1, false));
        // Keyboard selection previews: two slow in a row demote; a quick one in between does
        // not.
        s.slow = 0;
        s.note_selection(Duration::from_millis(5), FAST_BUDGET);
        s.note_selection(Duration::from_micros(5), FAST_BUDGET);
        s.note_selection(Duration::from_millis(5), FAST_BUDGET);
        assert!(s.demoted.is_none());
        s.note_selection(Duration::from_millis(5), FAST_BUDGET);
        assert!(s.demoted.is_some());
    }

    fn percentile(v: &mut [Duration], p: f64) -> Duration {
        v.sort();
        v[((v.len() as f64 - 1.0) * p).round() as usize]
    }

    /// Times `FastState::change` and `ensure` (the copy's update, as the commit runs it) and
    /// `preview_with` at the caret (the band's ask) for `keys` typed at `at` (`None`: the end)
    /// of `text`, and prints p50, p99 and the max.
    fn time_typing(label: &str, text: &str, at: Option<usize>, keys: &str, under: Under) {
        let faults = Faults::default();
        let mut s = state(text, under);
        let mut buffer = TextBuffer::from_str(text);
        let mut at = at.unwrap_or(text.len());
        let mut out = Vec::new();
        let mut version = 1;
        for _ in 0..4 {
            for ch in keys.chars() {
                let t = ch.to_string();
                let (next, desc) = commit(&buffer, &[(at..at, t.as_str())]);
                version += 1;
                let started = Instant::now();
                s.change(version, &next, &desc, under, &faults, Duration::MAX);
                let snap = s.ensure(version, under, &faults, Duration::MAX).cloned();
                // ## m4b-demofix-6 fix round 4 (m8): and the preview itself, as the band asks.
                let p = snap.as_ref().map(|snap| {
                    crate::preview::preview_with(
                        snap,
                        &hacivat_ui_editor::ExecAt::Carets(smallvec::smallvec![at + t.len()]),
                        hacivat_ui_editor::ExecAction::Execute1,
                        true,
                        None,
                        &crate::preview::RunPolicy::default(),
                    )
                });
                out.push(started.elapsed());
                std::hint::black_box(p);
                assert!(snap.is_some(), "{label}: applied");
                buffer = next;
                at += t.len();
            }
            let n = keys.len();
            let (next, desc) = commit(&buffer, &[(at - n..at, "")]);
            version += 1;
            s.change(version, &next, &desc, under, &faults, Duration::MAX);
            buffer = next;
            at -= n;
        }
        let n = out.len();
        println!(
            "{label:<44} {:>6} B  n={n}  p50={:?}  p99={:?}  max={:?}",
            text.len(),
            percentile(&mut out, 0.5),
            percentile(&mut out, 0.99),
            percentile(&mut out, 1.0)
        );
    }

    /// Times a fresh build (on the first ask after `open`, or after a new context).
    fn time_build(label: &str, text: &str, under: Under) {
        let mut v = Vec::new();
        for i in 0..20 {
            let mut s = FastState::default();
            s.open(i, &TextBuffer::from_str(text));
            let started = Instant::now();
            assert!(
                s.ensure(i, under, &Faults::default(), Duration::MAX)
                    .is_some()
            );
            v.push(started.elapsed());
        }
        println!(
            "{label:<44} {:>6} B  p50={:?}  max={:?}",
            text.len(),
            percentile(&mut v, 0.5),
            percentile(&mut v, 1.0)
        );
    }

    fn fill(block: &str, bytes: usize) -> String {
        block
            .repeat(bytes / block.len().max(1))
            .chars()
            .take(bytes)
            .collect()
    }

    /// ## m4b-demofix-6 fix round 3 (I2, M3): what the copy costs on the UI thread, measured
    /// on `FastState::change` + `ensure` themselves, over the shapes that make the splitter
    /// read the whole text again. Run by hand (sql-lexer and sql-split build at -O2 in every
    /// profile): `cargo test -p hacivat-sql-editor --lib same_frame_cost -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore = "a measurement: run by hand"]
    fn same_frame_cost() {
        const BLOCK: &str = "SELECT ad, nufus\n  FROM sehir\n WHERE ad LIKE 'İ%'\n ORDER BY nufus DESC;\n\n-- the big ones\nUPDATE sehir SET nufus = nufus + 1 WHERE id = 42;\n\n";
        let line = "select ad, nufus from sehir where ad like 'İ%';";
        let proc = "CREATE PROCEDURE p() BEGIN\n  DECLARE x INT;\n  IF x > 1 THEN SELECT 1; ELSE SELECT 2; END IF;\n  WHILE x < 9 DO SET x = x + 1; END WHILE;\nEND//\n";
        // Up to the cap (a text over it is not the copy's); typing adds the line.
        for cap in [4 * 1024, FAST_PREVIEW_CAP - 128] {
            println!("-- at {cap} B");
            let text = fill(BLOCK, cap);
            let mid = text[..text.len() / 2].rfind('\n').map_or(0, |i| i + 1);
            time_typing("console, the PO's line at the end", &text, None, line, pg());
            time_typing(
                "console, the PO's line in the middle",
                &text,
                Some(mid),
                line,
                pg(),
            );
            time_typing("console, a quote at the start", &text, Some(0), "'x'", pg());
            time_typing("console, `/*` at the start", &text, Some(0), "/*", pg());
            let my = format!("DELIMITER //\n{}DELIMITER ;\n", fill(proc, cap - 40));
            time_typing(
                "MySQL DELIMITER + compound bodies, end",
                &my,
                None,
                line,
                mysql(),
            );
            time_typing(
                "MySQL DELIMITER + compound, start",
                &my,
                Some(13),
                "BEGIN ",
                mysql(),
            );
            let psql_if = fill(
                "\\if :x\nSELECT 1;\n\\elif :y\nSELECT 2;\n\\else\nSELECT 3;\n\\endif\n",
                cap,
            );
            time_typing(
                "psql \\if branches, start",
                &psql_if,
                Some(0),
                "SELECT 0;\n",
                pg(),
            );
            time_typing("psql \\if branches, end", &psql_if, None, line, pg());
            let one_line = fill("SELECT a, b, c FROM t WHERE a = 'x' AND b = 2 ", cap);
            time_typing("a single line, start", &one_line, Some(0), "'", pg());
            time_typing("a single line, end", &one_line, None, line, pg());
            let tiny = ";".repeat(cap);
            time_typing("empty statements (`;`), start", &tiny, Some(0), "x;", pg());
            let small = fill("x;", cap);
            time_typing(
                "tiny statements (`x;`), middle",
                &small,
                Some(cap / 2),
                "'",
                pg(),
            );
            for (label, text, under) in [
                ("build on the first ask: console", fill(BLOCK, cap), pg()),
                (
                    "build on a new context: MySQL compound",
                    my.clone(),
                    mysql(),
                ),
                ("build: empty statements", tiny.clone(), pg()),
                ("build: psql \\if branches", psql_if.clone(), pg()),
            ] {
                time_build(label, &text, under);
            }
        }
    }
}
