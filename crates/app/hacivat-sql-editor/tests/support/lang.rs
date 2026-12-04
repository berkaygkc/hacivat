// ## m5-t36: helpers of the analysis-host tests (`host.rs`, `bridge.rs`, `service_m5.rs`): a
// document on a service with its own host, fake readers (the `sql-ide` entries are same-wave
// stubs until Tasks 33a-35: the fakes read `sql-sema`'s real `Analysis`), and waits that move
// the fake clock while the pool works in real time.
#![allow(dead_code)]

use std::cell::RefCell;
// ## m5-t39 (named exception): the readers take the document's libpg_query oracle.
use sql_ide::diagnostics::PgFirstError;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::TestAppContext;
use hacivat_meta::ids::NsKey;
use hacivat_meta::kind::ObjectKind;
use hacivat_meta::name::{DialectId as MetaDialect, FoldRule, IdentCtx, NameClass};
use hacivat_meta::namespace::{Level, NamespaceSnapshot, NsMeta, Obj, Subtree, Watermark};
use hacivat_meta::props::{Props, TableProps};
use hacivat_meta::snapshot::{
    Catalog, CatalogChange, ContainerKey, Flavor, LoadState, Publisher, ServerFacts,
};
use hacivat_sql_editor::{AnalysisHost, SqlLanguageService};
use hacivat_text::{
    Annotations, ChangeSet, EditorModel, ModelConfig, Origin, Transaction, UserEvent,
};
use hacivat_ui_editor::{DocId, LanguageService};
use smallvec::SmallVec;
use sql_catalog::Lookup;
use sql_dialect::{ClientFlavor, DialectCtx};
use sql_ide::{
    CompletionConfig, CompletionItem, CompletionList, InsertText, ItemKind, MatchTier, Trigger,
    ValidFor,
};
use sql_sema::{Analysis, Cancelled, FileId};
use sql_syntax::{Diag, DiagSource, Severity};
use sql_text::{TextRange, TextSize};

use super::connected;

/// A host of its own (holds and probes never reach other tests' services).
pub fn private_host() -> Arc<AnalysisHost> {
    Arc::new(AnalysisHost::new(2))
}

/// One document on a service over `host`, edited through an `EditorModel`.
pub struct LDoc {
    pub doc: DocId,
    pub model: EditorModel,
    pub svc: Rc<SqlLanguageService>,
    pub host: Arc<AnalysisHost>,
}

impl LDoc {
    /// Opens `text` under `sql` (connected) on a new service over `host`.
    pub fn open(
        cx: &mut TestAppContext,
        host: &Arc<AnalysisHost>,
        text: &str,
        sql: (DialectCtx, ClientFlavor),
    ) -> LDoc {
        let svc = SqlLanguageService::with_host(host.clone());
        svc.set_fast_budget(Duration::MAX);
        LDoc::open_on(cx, svc, DocId(7), text, sql, |_| {})
    }

    /// Opens `text` as `doc` on `svc`, calling `before` before `open` (an origin, a binding).
    pub fn open_on(
        cx: &mut TestAppContext,
        svc: Rc<SqlLanguageService>,
        doc: DocId,
        text: &str,
        sql: (DialectCtx, ClientFlavor),
        before: impl FnOnce(&mut gpui::App),
    ) -> LDoc {
        let host = svc.host().clone();
        cx.update(|cx| {
            svc.set_sql_context(doc, sql.0, sql.1, cx);
            before(cx);
        });
        let model = EditorModel::new(text, ModelConfig::default());
        let snap = model.snapshot();
        cx.update(|cx| svc.open(doc, &snap, connected(), cx));
        LDoc {
            doc,
            model,
            svc,
            host,
        }
    }

    pub fn version(&self) -> u64 {
        self.model.snapshot().version
    }

    pub fn text(&self) -> String {
        self.model.buffer().to_string_with_bom()
    }

    /// Replaces `r` with `text` and tells the service.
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
        cx.update(|cx| self.svc.change(self.doc, &snap, &committed.desc, cx));
    }

    /// The diagnostics at the editor's version over the whole text, as `(range, code)`.
    pub fn diags(&self) -> Vec<(Range<usize>, String)> {
        self.svc
            .analysis_diagnostics(self.doc, self.version(), 0..usize::MAX)
            .into_iter()
            .map(|d| (span(d.range), d.code.to_string()))
            .collect()
    }

    /// Waits until the diagnostics satisfy `f`.
    pub fn wait_diags(
        &self,
        cx: &mut TestAppContext,
        what: &str,
        f: impl Fn(&[(Range<usize>, String)]) -> bool,
    ) -> Vec<(Range<usize>, String)> {
        wait_until(cx, what, || f(&self.diags()));
        self.diags()
    }
}

pub fn span(r: TextRange) -> Range<usize> {
    usize::from(r.start())..usize::from(r.end())
}

pub fn tr(r: Range<usize>) -> TextRange {
    TextRange::new(TextSize::from(r.start as u32), TextSize::from(r.end as u32))
}

/// Moves the fake clock by 2 ms (a reply is looked for every 2 ms) and lets real time pass
/// (reads run on the pool's own threads) until `f` holds; a minute at most.
pub fn wait_until(cx: &mut TestAppContext, what: &str, mut f: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        cx.executor().advance_clock(Duration::from_millis(2));
        cx.run_until_parked();
        if f() {
            return;
        }
        assert!(Instant::now() < until, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Moves the fake clock by `ms` in 2 ms steps, letting the pool work between steps.
pub fn pass_fake(cx: &mut TestAppContext, ms: u64) {
    for _ in 0..ms / 2 {
        cx.executor().advance_clock(Duration::from_millis(2));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn diag(range: TextRange, code: &str, source: DiagSource) -> Diag {
    Diag {
        range,
        severity: Severity::Error,
        source,
        code: Arc::from(code),
        args: SmallVec::new(),
        fixes: SmallVec::new(),
    }
}

/// A diagnostics reader that reports every `bad` word of the text (semantic stage) and every
/// `oops` word (parse stage), statements touching `range` only.
pub fn word_diagnostics(
    a: &Analysis,
    f: FileId,
    range: TextRange,
    _: Option<&dyn PgFirstError>,
) -> Result<Vec<Diag>, Cancelled> {
    let text = a.text(f)?.unwrap_or_else(|| Arc::from(""));
    let mut out = Vec::new();
    for (word, code, source) in [
        ("bad", "fake.bad", DiagSource::Resolve),
        ("oops", "fake.oops", DiagSource::Parse),
    ] {
        for (at, _) in text.match_indices(word) {
            let r = tr(at..at + word.len());
            if range.contains_range(r) {
                out.push(diag(r, code, source));
            }
        }
    }
    Ok(out)
}

/// A diagnostics reader that reports each name of the statements touching `range` with its
/// resolution (`name.found`, `name.missing`, `name.unknown`), from `sql-sema` (real).
pub fn name_diagnostics(
    a: &Analysis,
    f: FileId,
    range: TextRange,
    _: Option<&dyn PgFirstError>,
) -> Result<Vec<Diag>, Cancelled> {
    let mut out = Vec::new();
    for (i, r) in a.statement_ranges(f)?.into_iter().enumerate() {
        if r.end() < range.start() || range.end() < r.start() {
            continue;
        }
        for n in a.names(f, i as u32)? {
            let code = match n.resolution {
                Lookup::Found(_) => "name.found",
                Lookup::Missing(_) => "name.missing",
                Lookup::Unknown(_) => "name.unknown",
            };
            out.push(diag(n.range, code, DiagSource::Resolve));
        }
    }
    Ok(out)
}

/// `sql-sema`'s own diagnostics (parse errors and certain misses; what Task 35 aggregates).
pub fn sema_diagnostics(
    a: &Analysis,
    f: FileId,
    range: TextRange,
    _: Option<&dyn PgFirstError>,
) -> Result<Vec<Diag>, Cancelled> {
    a.diagnostics(f, range)
}

/// A completion reader that offers `users`, replacing the identifier before the caret.
pub fn ident_completion(
    a: &Analysis,
    f: FileId,
    at: TextSize,
    _: Trigger,
    _: &CompletionConfig,
) -> Result<CompletionList, Cancelled> {
    let text = a.text(f)?.unwrap_or_else(|| Arc::from(""));
    let end = usize::from(at).min(text.len());
    let start = text[..end]
        .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
        .map_or(0, |i| i + 1);
    Ok(CompletionList {
        items: vec![CompletionItem {
            label: Arc::from("users"),
            kind: ItemKind::Table,
            detail: None,
            insert: InsertText {
                text: Arc::from("users"),
                caret: None,
            },
            sort_score: 0,
            tier: MatchTier::Prefix,
            preselect: true,
            filter_key: Arc::from("users"),
        }],
        replace_range: tr(start..end),
        valid_for: ValidFor::IdentifierPrefix,
        is_incomplete: false,
        // ## m5-t38-completion (named exception: the new field)
        unavailable: false,
    })
}

/// A completion reader that parses and resolves the statement at the caret (a real tree
/// walk on the reader's stack) and offers nothing.
pub fn resolving_completion(
    a: &Analysis,
    f: FileId,
    at: TextSize,
    _: Trigger,
    _: &CompletionConfig,
) -> Result<CompletionList, Cancelled> {
    if let Some(i) = a.statement_at(f, at)? {
        let _ = a.parse(f, i)?;
        let _ = a.names(f, i)?;
        let _ = a.scopes(f, i)?;
    }
    Ok(CompletionList {
        items: Vec::new(),
        replace_range: TextRange::empty(at),
        valid_for: ValidFor::Nothing,
        is_incomplete: false,
        // ## m5-t38-completion (named exception: the new field)
        unavailable: false,
    })
}

/// A hover reader that parses the statement at the caret and answers nothing.
pub fn parsing_hover(
    a: &Analysis,
    f: FileId,
    at: TextSize,
    _: Option<&dyn PgFirstError>,
) -> Result<Option<sql_ide::HoverInfo>, Cancelled> {
    if let Some(i) = a.statement_at(f, at)? {
        let _ = a.parse(f, i)?;
        let _ = a.names(f, i)?;
    }
    Ok(None)
}

pub fn panicking_completion(
    _: &Analysis,
    _: FileId,
    _: TextSize,
    _: Trigger,
    _: &CompletionConfig,
) -> Result<CompletionList, Cancelled> {
    panic!("a fake completion reader panics")
}

pub fn panicking_hover(
    _: &Analysis,
    _: FileId,
    _: TextSize,
    _: Option<&dyn PgFirstError>,
) -> Result<Option<sql_ide::HoverInfo>, Cancelled> {
    panic!("a fake hover reader panics")
}

pub fn panicking_diagnostics(
    _: &Analysis,
    _: FileId,
    _: TextRange,
    _: Option<&dyn PgFirstError>,
) -> Result<Vec<Diag>, Cancelled> {
    panic!("a fake diagnostics reader panics")
}

/// Recorded replies of a request.
pub type Replies<T> = Rc<RefCell<Vec<T>>>;

pub fn replies<T>() -> Replies<T> {
    Rc::new(RefCell::new(Vec::new()))
}

/// Task 5's PostgreSQL seed catalog (search path `pg_catalog`, `public`) as a fixed view.
pub fn seed_view() -> Arc<dyn sql_catalog::CatalogView> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../sql/sql-testkit/corpus/catalog/seed.json"
    );
    let json = std::fs::read_to_string(path).expect("the seed catalog");
    Arc::new(sql_catalog::MemCatalog::from_json(&json).expect("a valid seed"))
}

// ---- M4 catalogs (MySQL: no database level) ---------------------------------------------------

pub fn my_ident() -> IdentCtx {
    IdentCtx {
        lower_case_table_names: 0,
        ..IdentCtx::new(MetaDialect::MySql)
    }
}

/// A MySQL catalog whose server list is loaded, with `loaded` namespaces (schema, tables) at
/// `Structure` and `listed` namespaces listed but not loaded.
pub fn my_catalog(loaded: &[(&str, &[&str])], listed: &[&str]) -> (Arc<Catalog>, Publisher) {
    let catalog = Arc::new(Catalog::new(Arc::new(ServerFacts::new(
        Flavor::MySql,
        my_ident(),
    ))));
    let publisher = catalog.publisher().expect("the writer");
    let mut changes = Vec::new();
    for (schema, tables) in loaded {
        changes.extend(put_ns(schema, tables));
    }
    for schema in listed {
        changes.push(CatalogChange::SetState(
            ContainerKey::Namespace(NsKey::schema([*schema])),
            LoadState::NotLoaded,
        ));
    }
    changes.push(CatalogChange::SetState(
        ContainerKey::schema_list(None),
        loaded_at(Level::Names),
    ));
    publisher.publish(changes).expect("published");
    (catalog, publisher)
}

fn loaded_at(level: Level) -> LoadState {
    LoadState::Loaded {
        level,
        at: std::time::SystemTime::UNIX_EPOCH,
        watermark: Watermark::None,
        stale: false,
    }
}

/// The changes that publish schema `schema` with `tables` (no columns), loaded at `Structure`.
pub fn put_ns(schema: &str, tables: &[&str]) -> Vec<CatalogChange> {
    let ctx = my_ident();
    let fold = FoldRule::for_names(MetaDialect::MySql, &ctx, NameClass::Table)
        .expect("lower_case_table_names 0");
    let mut tree = Subtree::new(Obj::new(ObjectKind::Schema, schema));
    for t in tables {
        let root = Obj::new(ObjectKind::Table, *t)
            .with_props(Props::Table(Arc::new(TableProps::default())));
        let st = Subtree::with_capacity(root, 1);
        let r = tree.root();
        tree.graft_under(r, st);
    }
    let key = NsKey::schema([schema]);
    let ns = NamespaceSnapshot::build(key.clone(), Flavor::MySql, fold, NsMeta::default(), tree)
        .expect("a valid namespace");
    vec![
        CatalogChange::SetState(ContainerKey::Namespace(key), loaded_at(Level::Structure)),
        CatalogChange::Put(Arc::new(ns)),
    ]
}
