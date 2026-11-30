// ## m4b-demofix-6 fix round 2 (controller ruling R-DF-11)
//! The same-frame Run preview (PO demo F13): a document no longer than [`FAST_PREVIEW_CAP`]
//! keeps a second `SqlDocument` on the UI thread, brought up to every committed version in the
//! commit path (`LanguageService::change`, before the editor asks), so the Run preview of the
//! version just typed is ready before its frame paints: no gap for the band to carry across.
//!
//! **The same answer as Run.** It is the worker's own code: `SqlDocument::apply` with the
//! commit's edits (the incremental relex and resplit, which answers exactly as a document built
//! from the new text; `worker::tests::the_kept_document_is_brought_up_to_each_job`), or a fresh
//! document, then `preview_with`, the function the worker's analysis is asked through. So the
//! band reads the rules Run uses whichever answers first; the worker's analysis still lands
//! for highlighting, statements, folds and the token oracle.
//!
//! **The cap** (measured, `tests/fast_preview_cost.rs`, sql-lexer and sql-split at -O2 as in
//! every build): typing the PO's line key by key costs p99 33 µs at the end of a 10 KB console
//! and 49 µs of a 30 KB one; in the middle of the text a quote (the rest of the text becomes a
//! string) relexes and resplits it whole, as a fresh document does: p99 0.46 ms at 10 KB,
//! 0.74 ms at 16 KiB (one sample of 188 at 1.4 ms), 1.3 ms at 30 KB, 4.0 ms at 100 KB. So the
//! cap is 16 KiB: p99 under 1 ms; typical consoles are under 10 KB. A longer document keeps the 50 ms ask and the carried
//! band (`hacivat_ui_editor::preview`).
//!
//! A panic in the lexer or splitter is contained (as on the worker): the document drops its
//! fast copy, and the band falls back to the worker's analysis.

use hacivat_text::{ChangeDesc, Snapshot, TextBuffer};
use sql_dialect::{ClientFlavor, DialectCtx};
use sql_split::{DocSnapshot, SqlDocument};
use sql_text::{TextEdit, TextRange, TextSize};

use crate::chunks::RopeChunks;
use crate::worker::{Faults, contained};

/// The longest document (bytes) whose Run preview is computed in the commit path.
pub const FAST_PREVIEW_CAP: usize = 16 * 1024;

/// A document's UI-thread copy for the same-frame preview: at `version`, under the SQL context
/// of `generation`.
pub(crate) struct Fast {
    pub version: u64,
    pub generation: u64,
    pub snap: DocSnapshot,
    doc: SqlDocument,
    buffer: TextBuffer,
    ctx: DialectCtx,
    flavor: ClientFlavor,
}

/// Where the copy is brought from: the change that made `snap` from the copy's version, or
/// nothing (a fresh document).
pub(crate) struct Update<'a> {
    pub snap: &'a Snapshot,
    pub desc: Option<&'a ChangeDesc>,
    pub generation: u64,
    pub ctx: DialectCtx,
    pub flavor: ClientFlavor,
}

/// `fast` brought up to `u.snap`: the change applied when `fast` is the version before under
/// the same context, else a fresh document; `None` over the cap or after a contained panic.
pub(crate) fn update(fast: Option<Fast>, u: &Update<'_>, faults: &Faults) -> Option<Fast> {
    let buffer = &u.snap.buffer;
    if buffer.len_bytes() > FAST_PREVIEW_CAP {
        return None;
    }
    contained(faults, move || {
        let applied = fast.and_then(|f| {
            let follows = f.generation == u.generation
                && f.ctx == u.ctx
                && f.flavor == u.flavor
                && f.version + 1 == u.snap.version;
            let desc = u.desc.filter(|_| follows)?;
            let mut doc = f.doc;
            doc.apply(&edits(desc, buffer)).ok()?;
            Some(doc)
        });
        let doc = applied.unwrap_or_else(|| {
            SqlDocument::from_chunks(&RopeChunks(buffer.clone()), u.ctx, u.flavor)
        });
        let snap = doc.snapshot();
        // Computed here, once, as on the worker: the preview resolves in execution mode.
        let _ = snap.execution_split();
        Fast {
            version: u.snap.version,
            generation: u.generation,
            snap,
            doc,
            buffer: buffer.clone(),
            ctx: u.ctx,
            flavor: u.flavor,
        }
    })
}

/// The copy rebuilt under a new SQL context (its text unchanged).
pub(crate) fn recontext(
    fast: Option<Fast>,
    generation: u64,
    ctx: DialectCtx,
    flavor: ClientFlavor,
    faults: &Faults,
) -> Option<Fast> {
    let f = fast?;
    let snap = Snapshot {
        buffer: f.buffer,
        selection: hacivat_text::SelectionSet::single(hacivat_text::SelectionRange::new(0, 0)),
        version: f.version,
    };
    update(
        None,
        &Update {
            snap: &snap,
            desc: None,
            generation,
            ctx,
            flavor,
        },
        faults,
    )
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
