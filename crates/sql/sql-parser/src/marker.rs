//! Markers and `precede` (alg/11 PARSE-02 data structures, rust-analyzer's design). A
//! [`Marker`] is an open node: it must be completed (with its kind) or abandoned. In debug
//! builds, dropping one otherwise panics (a "drop bomb": a grammar bug that would silently lose a
//! node); the bomb stays quiet while the thread unwinds, so a guard's hard stop or a caught
//! panic never turns into a double panic.

use sql_syntax::SyntaxKind;

use crate::event::Event;
use crate::parser::Parser;

/// An open node.
#[derive(Debug)]
#[must_use = "a marker must be completed or abandoned"]
pub struct Marker {
    pos: u32,
    bomb: DropBomb,
}

/// A completed node, which [`CompletedMarker::precede`] can wrap in a new parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletedMarker {
    pos: u32,
    kind: SyntaxKind,
}

impl Marker {
    /// The position of a marker started after an abort (fix round 1, M3): it records nothing,
    /// and completing or abandoning it does nothing.
    pub(crate) const SENTINEL: u32 = u32::MAX;

    pub(crate) fn new(pos: u32) -> Marker {
        Marker {
            pos,
            bomb: DropBomb::armed(),
        }
    }

    /// Closes the node as `kind`.
    pub fn complete(mut self, p: &mut Parser<'_>, kind: SyntaxKind) -> CompletedMarker {
        self.bomb.defuse();
        p.complete_marker(self.pos, kind);
        CompletedMarker {
            pos: self.pos,
            kind,
        }
    }

    /// Drops the node: its children (if any) belong to its parent.
    pub fn abandon(mut self, p: &mut Parser<'_>) {
        self.bomb.defuse();
        p.abandon_marker(self.pos);
    }
}

impl CompletedMarker {
    /// A new open node that will become this node's parent (left recursion without recursion:
    /// `a + b + c` is built by preceding the finished `a + b`).
    pub fn precede(self, p: &mut Parser<'_>) -> Marker {
        let m = p.start();
        p.set_forward_parent(self.pos, m.pos);
        m
    }

    /// The node's kind.
    pub fn kind(&self) -> SyntaxKind {
        self.kind
    }
}

impl Parser<'_> {
    fn complete_marker(&mut self, pos: u32, kind: SyntaxKind) {
        if pos == Marker::SENTINEL {
            return;
        }
        if let Some(Event::Start { kind: k, .. }) = self.events.get_mut(pos as usize) {
            *k = kind;
        }
        self.events.push(Event::Finish);
    }

    /// The event stays, as a tombstone: popping it would leave a dangling `forward_parent` in a
    /// child that `precede` pointed at it.
    fn abandon_marker(&mut self, pos: u32) {
        if let Some(e @ Event::Start { .. }) = self.events.get_mut(pos as usize) {
            *e = Event::TOMBSTONE;
        }
    }

    fn set_forward_parent(&mut self, child: u32, parent: u32) {
        if let Some(Event::Start { forward_parent, .. }) = self.events.get_mut(child as usize) {
            *forward_parent = parent
                .checked_sub(child)
                .filter(|_| parent != Marker::SENTINEL);
        }
    }
}

/// Panics on drop unless defused (debug builds only).
#[derive(Debug)]
struct DropBomb {
    #[cfg(debug_assertions)]
    armed: bool,
}

impl DropBomb {
    fn armed() -> DropBomb {
        DropBomb {
            #[cfg(debug_assertions)]
            armed: true,
        }
    }

    fn defuse(&mut self) {
        #[cfg(debug_assertions)]
        {
            self.armed = false;
        }
    }
}

#[cfg(debug_assertions)]
impl Drop for DropBomb {
    fn drop(&mut self) {
        if self.armed && !std::thread::panicking() {
            panic!("a parser marker was dropped without complete() or abandon()");
        }
    }
}
