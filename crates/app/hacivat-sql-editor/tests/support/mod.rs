//! Shared helpers for the SQL language service tests (Task 24): a document driven through the
//! `LanguageService` seam by a real `EditorModel`, as the editor view drives it.
#![allow(dead_code)]

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::TestAppContext;
use hacivat_sql_editor::SqlLanguageService;
use hacivat_text::display::Decoration;
use hacivat_text::{
    Annotations, ChangeSet, EditorModel, ModelConfig, Origin, Snapshot, Transaction, UserEvent,
};
use hacivat_ui_editor::{
    DocContext, DocId, ExecAction, ExecAt, ExecPreview, HighlightClass, LanguageService, Tier,
};
use smallvec::smallvec;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};

pub const DOC: DocId = DocId(7);

pub fn pg() -> (DialectCtx, ClientFlavor) {
    (
        DialectCtx::new(DialectId::Postgres, None),
        ClientFlavor::Psql,
    )
}

pub fn mysql() -> (DialectCtx, ClientFlavor) {
    (
        DialectCtx::new(DialectId::MySql, None),
        ClientFlavor::MySqlCli,
    )
}

/// MySQL at a known server version.
pub fn mysql_at(major: u16, minor: u16, patch: u16) -> (DialectCtx, ClientFlavor) {
    let v = ServerVersion {
        major,
        minor,
        patch,
    };
    (
        DialectCtx::new(DialectId::MySql, Some(v)),
        ClientFlavor::MySqlCli,
    )
}

pub fn sqlite() -> (DialectCtx, ClientFlavor) {
    (
        DialectCtx::new(DialectId::Sqlite, None),
        ClientFlavor::Sqlite3,
    )
}

pub fn connected() -> DocContext {
    DocContext {
        connected: true,
        tier: Tier::Full,
    }
}

pub fn caret(at: usize) -> ExecAt {
    ExecAt::Carets(smallvec![at])
}

pub fn selection(r: Range<usize>) -> ExecAt {
    ExecAt::Selections(smallvec![r])
}

/// One document open in a service, edited through an `EditorModel`.
pub struct Doc {
    pub model: EditorModel,
    pub svc: Rc<SqlLanguageService>,
}

impl Doc {
    /// Opens `text` (connected) with the console's SQL context `sql` when given. Nothing is
    /// analysed until the executor runs.
    pub fn open(
        cx: &mut TestAppContext,
        text: &str,
        sql: Option<(DialectCtx, ClientFlavor)>,
    ) -> Doc {
        let svc = SqlLanguageService::new();
        // ## m4b-demofix-6 fix round 4 (m3): a slow test machine never demotes the copy.
        svc.set_fast_budget(std::time::Duration::MAX);
        if let Some((ctx, flavor)) = sql {
            cx.update(|cx| svc.set_sql_context(DOC, ctx, flavor, cx));
        }
        let model = EditorModel::new(text, ModelConfig::default());
        let snap = model.snapshot();
        cx.update(|cx| svc.open(DOC, &snap, connected(), cx));
        Doc { model, svc }
    }

    /// Opens `text` and lets the first analysis land.
    pub fn analysed(cx: &mut TestAppContext, text: &str, sql: (DialectCtx, ClientFlavor)) -> Doc {
        let d = Doc::open(cx, text, Some(sql));
        cx.run_until_parked();
        d
    }

    /// Replaces `r` with `text` and tells the service, as the view's `apply_committed` does.
    pub fn edit(&mut self, cx: &mut TestAppContext, r: Range<usize>, text: &str) {
        let tr = Transaction {
            changes: ChangeSet::from_edits(self.model.buffer().len_bytes(), [(r, Arc::from(text))])
                .expect("the edit fits the text"),
            selection: None,
            ann: Annotations {
                user_event: UserEvent::InputType,
                add_to_history: false,
                time: Instant::now(),
                origin: Origin::User,
            },
        };
        let committed = self.model.dispatch(tr).expect("the edit applies");
        let snap = self.model.snapshot();
        cx.update(|cx| self.svc.change(DOC, &snap, &committed.desc, cx));
    }

    pub fn text(&self) -> String {
        self.model.buffer().to_string_with_bom()
    }

    pub fn snap(&self) -> Snapshot {
        self.model.snapshot()
    }

    pub fn version(&self) -> u64 {
        self.model.snapshot().version
    }

    /// The highlight marks over `range` at the current version, in order.
    pub fn marks(&self, range: Range<usize>) -> Vec<(Range<usize>, HighlightClass)> {
        let sources = self.svc.decoration_sources(DOC);
        let snap = self.snap();
        let mut out = Vec::new();
        for s in &sources {
            let set = s.decorations(&snap, self.model.changelog(), range.clone());
            for (r, d) in set.query(range.clone()) {
                if let Decoration::Mark { style } = d
                    && let Some(class) = HighlightClass::from_style(*style)
                {
                    out.push((r, class));
                }
            }
        }
        out
    }

    /// Every mark of the document.
    pub fn all_marks(&self) -> Vec<(Range<usize>, HighlightClass)> {
        self.marks(0..self.model.buffer().len_bytes())
    }

    /// The classes of the marks that cover exactly the `n`th occurrence of `piece`.
    pub fn classes_of(&self, piece: &str, n: usize) -> Vec<HighlightClass> {
        let text = self.text();
        let at = text
            .match_indices(piece)
            .nth(n)
            .unwrap_or_else(|| panic!("{piece:?} occurs {n} times in {text:?}"))
            .0;
        let r = at..at + piece.len();
        self.all_marks()
            .into_iter()
            .filter(|(m, _)| *m == r)
            .map(|(_, c)| c)
            .collect()
    }

    /// The words the token oracle gives for line `line` (0-based), as text.
    pub fn words(&self, line: usize) -> Option<Vec<String>> {
        let buf = self.model.buffer();
        let body = buf.line_range(line, false);
        let words = self.svc.token_oracle(DOC).words_on_line(body)?;
        Some(
            words
                .into_iter()
                .map(|w| buf.slice(w).into_owned())
                .collect(),
        )
    }

    pub fn preview(&self, at: &ExecAt, action: ExecAction) -> Option<ExecPreview> {
        self.svc.exec_preview(DOC, self.version(), at, action)
    }

    /// The texts of a preview's ranges.
    pub fn texts(&self, p: &ExecPreview) -> Vec<String> {
        let text = self.text();
        p.ranges
            .iter()
            .map(|r| text[r.clone()].to_owned())
            .collect()
    }
}

/// A small deterministic generator (xorshift64*), so the edit sequences are reproducible.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(2_685_821_657_736_338_717)
    }

    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
}

// ## m5-t24
/// Moves the fake clock by `ms` milliseconds and runs what is ready: a parse pass's reply is
/// looked for every 2 ms (`worker::PASS_POLL`), so a syntax lands only as the clock moves.
pub fn step(cx: &mut TestAppContext, ms: u64) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(ms));
    cx.run_until_parked();
}

/// Waits until the syntax of `d` landed for the editor's version and its last pass ended
/// (parses run on the pool's own threads: real time passes too).
pub fn settle_syntax(cx: &mut TestAppContext, d: &Doc) {
    let until = Instant::now() + std::time::Duration::from_secs(60);
    loop {
        step(cx, 2);
        if d.svc.syntax_settled(DOC) {
            return;
        }
        assert!(Instant::now() < until, "timed out: the syntax settles");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

// ## m5-t24
impl Doc {
    /// Moves the main caret to `at` (a selection-only commit: no new version, nothing told to
    /// the service, as the view's caret moves).
    pub fn caret_to(&mut self, at: usize) {
        let tr = Transaction {
            changes: ChangeSet::from_edits(self.model.buffer().len_bytes(), []).expect("no edit"),
            selection: Some(hacivat_text::SelectionSet::cursor(at)),
            ann: Annotations {
                user_event: UserEvent::Move,
                add_to_history: false,
                time: Instant::now(),
                origin: Origin::User,
            },
        };
        self.model.dispatch(tr).expect("the caret moves");
    }
}

// ## m5-t24-fr1
impl Doc {
    /// Whether an error-token underline (`hacivat_ui_editor::ERROR_UNDERLINE`) covers exactly
    /// `r` at the current version.
    pub fn underlined_at(&self, r: Range<usize>) -> bool {
        let snap = self.snap();
        self.svc.decoration_sources(DOC).iter().any(|s| {
            s.decorations(&snap, self.model.changelog(), r.clone())
                .query(r.clone())
                .any(|(m, d)| {
                    m == r
                        && matches!(d, Decoration::Mark { style }
                            if *style == hacivat_ui_editor::ERROR_UNDERLINE)
                })
        })
    }

    /// [`Doc::underlined_at`] over the `n`th occurrence of `piece`.
    pub fn underlined(&self, piece: &str, n: usize) -> bool {
        let text = self.text();
        let at = text
            .match_indices(piece)
            .nth(n)
            .unwrap_or_else(|| panic!("{piece:?} occurs {n} times in {text:?}"))
            .0;
        self.underlined_at(at..at + piece.len())
    }

    /// The classes of the marks that cover exactly `r`.
    pub fn classes_at(&self, r: Range<usize>) -> Vec<HighlightClass> {
        self.marks(r.clone())
            .into_iter()
            .filter(|(m, _)| *m == r)
            .map(|(_, c)| c)
            .collect()
    }
}

// ## m5-t36: the analysis-host helpers.
pub mod lang;
