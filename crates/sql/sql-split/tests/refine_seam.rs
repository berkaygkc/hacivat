//! M5 Task 1a: the editor refinement seam returns the items unchanged until Task 46, whatever
//! the oracle says.

use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use sql_split::refine::{FragmentOracle, FragmentVerdict, refine};
use sql_split::{Item, SqlDocument};
use sql_text::TextRange;

struct Says(FragmentVerdict);
impl FragmentOracle for Says {
    fn check(&self, _: &str, _: &[TextRange]) -> FragmentVerdict {
        self.0
    }
}

#[test]
fn stub_refine_returns_the_items_unchanged() {
    let text = "WITH x AS (SELECT 1)\n\nSELECT * FROM x;\nINSERT INTO t\n\nSELECT 2;";
    let doc = SqlDocument::new(
        text.to_string(),
        DialectCtx::new(DialectId::MySql, None),
        ClientFlavor::None,
    );
    let items: Vec<Item> = doc.snapshot().editor_split().items.clone();
    assert!(!items.is_empty());
    for v in [
        FragmentVerdict::WholeParses,
        FragmentVerdict::WholeFailsPiecesParse,
        FragmentVerdict::Neither,
        FragmentVerdict::Unavailable,
    ] {
        let r = refine(&items, text, &Says(v));
        assert_eq!(r.items, items, "{v:?}");
        assert!(!r.changed);
    }
}
