//! M5 Task 29: the Doc IR (SQL-FMT-01 step 3's primitives) as an arena built bottom-up.

use sql_fmt::doc::{Doc, DocNode};

#[test]
fn every_primitive_is_a_node_of_the_arena() {
    let mut d = Doc::new();
    let a = d.text("a");
    let space = d.space();
    let line = d.line();
    let soft = d.soft_line();
    let hard = d.hard_line();
    let bp = d.break_parent();
    let gid = d.group_id();
    let body = d.concat([a, space, line, soft]);
    let group = d.group_with_id(gid, body);
    let indent = d.indent(group);
    let align = d.align(3, indent);
    let flat = d.text("f");
    let broken = d.text("b");
    let if_break = d.if_break(broken, flat, Some(gid));
    let fill = d.fill([a, line, a]);
    let suffix = d.line_suffix(a);
    let ag = d.align_group_id();
    let cell = d.align_cell(ag, 0, 0, a);
    let agroup = d.align_group(ag, cell);
    let root = d.concat([align, if_break, fill, suffix, hard, bp, agroup]);
    assert!(matches!(d.node(a), DocNode::Text(t) if &**t == "a"));
    assert!(matches!(d.node(space), DocNode::Space));
    assert!(matches!(d.node(line), DocNode::Line));
    assert!(matches!(d.node(soft), DocNode::SoftLine));
    assert!(matches!(d.node(hard), DocNode::HardLine));
    assert!(matches!(d.node(bp), DocNode::BreakParent));
    assert!(
        matches!(d.node(group), DocNode::Group { id, contents } if *id == gid && *contents == body)
    );
    assert!(matches!(d.node(indent), DocNode::Indent(g) if *g == group));
    assert!(matches!(d.node(align), DocNode::Align(3, i) if *i == indent));
    assert!(matches!(d.node(if_break), DocNode::IfBreak { group: Some(g), .. } if *g == gid));
    assert!(matches!(d.node(fill), DocNode::Fill(items) if items.len() == 3));
    assert!(matches!(d.node(suffix), DocNode::LineSuffix(x) if *x == a));
    assert!(
        matches!(d.node(cell), DocNode::AlignCell { group, row: 0, col: 0, .. } if *group == ag)
    );
    assert!(matches!(d.node(agroup), DocNode::AlignGroup { id, .. } if *id == ag));
    assert!(matches!(d.node(root), DocNode::Concat(parts) if parts.len() == 7));
}

#[test]
fn children_always_precede_their_parent() {
    // Built bottom-up, a doc has no cycle: every child id is smaller than its parent's.
    let mut d = Doc::new();
    let a = d.text("a");
    let b = d.text("b");
    let both = d.concat([a, b]);
    let g = d.group(both);
    assert!(a < both && b < both && both < g);
    assert_eq!(d.len(), 4);
}

#[test]
fn hard_lines_and_break_parents_break_every_enclosing_group() {
    let mut d = Doc::new();
    let a = d.text("a");
    let hard = d.hard_line();
    let inner_body = d.concat([a, hard]);
    let inner = d.group(inner_body);
    let outer = d.group(inner);
    let separate = d.group(a);
    let bp = d.break_parent();
    let with_bp = d.concat([a, bp]);
    let by_bp = d.group(with_bp);
    // A line suffix does not break its group: its contents print after the line.
    let suffix = d.line_suffix(hard);
    let by_suffix = d.group(suffix);
    let breaks = d.propagated_breaks();
    assert!(breaks[inner.index()]);
    assert!(breaks[outer.index()]);
    assert!(!breaks[separate.index()]);
    assert!(breaks[by_bp.index()]);
    assert!(!breaks[by_suffix.index()]);
}

#[test]
fn text_with_a_newline_is_kept_verbatim() {
    let mut d = Doc::new();
    let t = d.text("/* a\n   b */");
    assert!(matches!(d.node(t), DocNode::Text(s) if s.contains('\n')));
}
