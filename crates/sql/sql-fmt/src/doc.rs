//! The Doc IR (SQL-FMT-01 step 3; Task 29): the primitives the builders (Task 30) lay a
//! statement out with and the printer ([`crate::print`]) prints.
//!
//! A [`Doc`] is an arena: every constructor takes the ids of nodes already in it and returns a
//! new id, so a child's id is always smaller than its parent's and a doc can hold no cycle. A
//! node may be shared (the doc is a DAG). Texts are printed verbatim: a token with its own line
//! break (a block comment, a string) keeps it, and the printer never re-cases or re-spaces
//! inside a text.

/// A node of a [`Doc`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DocId(u32);

impl DocId {
    /// The node's index in the arena (`Doc::propagated_breaks` is indexed by it).
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// A group's id, for [`DocNode::IfBreak`] to follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GroupId(u32);

impl GroupId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// An alignment group's id ([`DocNode::AlignGroup`], [`DocNode::AlignCell`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AlignGroupId(u32);

impl AlignGroupId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// The primitives (alg/13 SQL-FMT-01 step 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocNode {
    /// Verbatim text (usually one token). The printer puts a space or a line break between two
    /// adjacent texts where joining them would change how they lex
    /// ([`crate::print::needs_space`], [`crate::print::needs_newline`]).
    Text(Box<str>),
    /// One space.
    Space,
    /// A space when its group is flat, a line break when it is broken.
    Line,
    /// Nothing when its group is flat, a line break when it is broken.
    SoftLine,
    /// Always a line break; breaks every enclosing group.
    HardLine,
    /// Flat if all of it fits on the line, else broken.
    Group { id: GroupId, contents: DocId },
    /// The contents, with line breaks indented one more unit.
    Indent(DocId),
    /// The contents, with line breaks indented by this many more columns.
    Align(u16, DocId),
    /// `broken` if the group (the enclosing one when `None`) is broken, else `flat`.
    IfBreak {
        broken: DocId,
        flat: DocId,
        group: Option<GroupId>,
    },
    /// Content and separators alternating (`[content, separator, content, …]`): as many
    /// contents per line as fit (an `IN` list).
    Fill(Vec<DocId>),
    /// Printed just before the next line break (or at the end): a trailing comment.
    LineSuffix(DocId),
    /// Breaks every enclosing group.
    BreakParent,
    /// The parts in order.
    Concat(Vec<DocId>),
    /// The scope of an alignment: its cells' columns are padded to a common display width.
    AlignGroup { id: AlignGroupId, contents: DocId },
    /// One cell of an alignment group, at a row and a column.
    AlignCell {
        group: AlignGroupId,
        row: u32,
        col: u16,
        contents: DocId,
    },
}

/// A doc: an arena of [`DocNode`]s.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Doc {
    nodes: Vec<DocNode>,
    groups: u32,
    align_groups: u32,
}

impl Doc {
    pub fn new() -> Self {
        Doc::default()
    }

    fn push(&mut self, node: DocNode) -> DocId {
        let id = u32::try_from(self.nodes.len()).expect("a doc of fewer than 4 G nodes");
        self.nodes.push(node);
        DocId(id)
    }

    /// The node `id`.
    ///
    /// # Panics
    /// If `id` is not a node of this doc.
    pub fn node(&self, id: DocId) -> &DocNode {
        &self.nodes[id.index()]
    }

    /// How many nodes the doc has.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// How many group ids and alignment group ids have been handed out.
    pub fn id_counts(&self) -> (usize, usize) {
        (self.groups as usize, self.align_groups as usize)
    }

    pub fn text(&mut self, text: impl Into<Box<str>>) -> DocId {
        self.push(DocNode::Text(text.into()))
    }

    pub fn space(&mut self) -> DocId {
        self.push(DocNode::Space)
    }

    pub fn line(&mut self) -> DocId {
        self.push(DocNode::Line)
    }

    pub fn soft_line(&mut self) -> DocId {
        self.push(DocNode::SoftLine)
    }

    pub fn hard_line(&mut self) -> DocId {
        self.push(DocNode::HardLine)
    }

    pub fn break_parent(&mut self) -> DocId {
        self.push(DocNode::BreakParent)
    }

    pub fn concat(&mut self, parts: impl IntoIterator<Item = DocId>) -> DocId {
        let parts = parts.into_iter().collect();
        self.push(DocNode::Concat(parts))
    }

    /// A fresh group id, for a group an [`DocNode::IfBreak`] built before it follows.
    pub fn group_id(&mut self) -> GroupId {
        let id = GroupId(self.groups);
        self.groups += 1;
        id
    }

    /// A group with a fresh id.
    pub fn group(&mut self, contents: DocId) -> DocId {
        let id = self.group_id();
        self.group_with_id(id, contents)
    }

    /// A group with the id `id` (from [`Doc::group_id`]; one group per id).
    pub fn group_with_id(&mut self, id: GroupId, contents: DocId) -> DocId {
        self.push(DocNode::Group { id, contents })
    }

    pub fn indent(&mut self, contents: DocId) -> DocId {
        self.push(DocNode::Indent(contents))
    }

    pub fn align(&mut self, columns: u16, contents: DocId) -> DocId {
        self.push(DocNode::Align(columns, contents))
    }

    pub fn if_break(&mut self, broken: DocId, flat: DocId, group: Option<GroupId>) -> DocId {
        self.push(DocNode::IfBreak {
            broken,
            flat,
            group,
        })
    }

    pub fn fill(&mut self, parts: impl IntoIterator<Item = DocId>) -> DocId {
        let parts = parts.into_iter().collect();
        self.push(DocNode::Fill(parts))
    }

    pub fn line_suffix(&mut self, contents: DocId) -> DocId {
        self.push(DocNode::LineSuffix(contents))
    }

    /// A fresh alignment group id, for the cells built before the group.
    pub fn align_group_id(&mut self) -> AlignGroupId {
        let id = AlignGroupId(self.align_groups);
        self.align_groups += 1;
        id
    }

    pub fn align_group(&mut self, id: AlignGroupId, contents: DocId) -> DocId {
        self.push(DocNode::AlignGroup { id, contents })
    }

    pub fn align_cell(
        &mut self,
        group: AlignGroupId,
        row: u32,
        col: u16,
        contents: DocId,
    ) -> DocId {
        self.push(DocNode::AlignCell {
            group,
            row,
            col,
            contents,
        })
    }

    /// For every node, whether it holds a [`DocNode::HardLine`] or a [`DocNode::BreakParent`]
    /// outside a line suffix: such a group is printed broken (the printer's pre-pass, alg/13
    /// SQL-FMT-01 step 6). One pass in id order, since children precede parents.
    pub fn propagated_breaks(&self) -> Vec<bool> {
        let mut breaks = vec![false; self.nodes.len()];
        for (i, node) in self.nodes.iter().enumerate() {
            let child = |id: &DocId| breaks[id.index()];
            breaks[i] = match node {
                DocNode::HardLine | DocNode::BreakParent => true,
                DocNode::Text(_)
                | DocNode::Space
                | DocNode::Line
                | DocNode::SoftLine
                | DocNode::LineSuffix(_) => false,
                DocNode::Group { contents, .. }
                | DocNode::Indent(contents)
                | DocNode::Align(_, contents)
                | DocNode::AlignGroup { contents, .. }
                | DocNode::AlignCell { contents, .. } => child(contents),
                DocNode::IfBreak { broken, flat, .. } => child(broken) || child(flat),
                DocNode::Fill(parts) | DocNode::Concat(parts) => parts.iter().any(child),
            };
        }
        breaks
    }
}
