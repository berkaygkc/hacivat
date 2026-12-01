//! Big-stack threads (R-M3-3, R-M5-25; ## m5-t01a fix round 1). Every thread that parses or
//! walks a syntax tree is started here, with [`BIG_STACK_BYTES`], and is marked as such inside the
//! thread; nothing else can set the mark, so [`on_big_stack`] never answers true on a small
//! stack. The users: `sql-parser`'s parse pool and its scoped `run_blocking` threads, the
//! analysis host (`hacivat-sql-editor`, Task 36), `sql-safety`'s classifier threads, and
//! `sql-oracle-pg`'s libpg_query thread.
//!
//! This crate is the lowest one all of them reach (it has no dependency but `text-size`), so the
//! mark is one thread-local for all.

use std::cell::Cell;
use std::io;
use std::thread::{self, JoinHandle, Scope, ScopedJoinHandle};

/// The smallest stack any parse, tree walk or classification runs on: 16 MiB.
pub const BIG_STACK_BYTES: usize = 16 << 20;

thread_local! {
    static ON_BIG_STACK: Cell<bool> = const { Cell::new(false) };
    // ## m5-t04a (fix round 1, M4; named exception): the address of a local at the thread's
    // start, so a parse can measure the room really left on the stack.
    static STACK_TOP: Cell<usize> = const { Cell::new(0) };
}

/// Whether the current thread was started by [`spawn_big_stack`] or [`scoped_big_stack`].
pub fn on_big_stack() -> bool {
    ON_BIG_STACK.with(Cell::get)
}

/// The address of a local in the caller's frame.
#[inline(always)]
fn here() -> usize {
    let x = 0u8;
    std::hint::black_box(&raw const x).addr()
}

fn mark() {
    ON_BIG_STACK.with(|on| on.set(true));
    STACK_TOP.with(|t| t.set(here()));
}

/// On a big-stack thread, how many bytes of its [`BIG_STACK_BYTES`] are left below the caller's
/// frame (measured from a local recorded when the thread started, so the few frames above that
/// are not counted: callers keep a margin). `None` on any other thread. The stack grows down on
/// every supported target.
pub fn stack_room() -> Option<usize> {
    if !on_big_stack() {
        return None;
    }
    let used = STACK_TOP.with(Cell::get).saturating_sub(here());
    Some(BIG_STACK_BYTES.saturating_sub(used))
}

/// Starts a thread named `name` with [`BIG_STACK_BYTES`] of stack, marks it, and runs `f` on it.
pub fn spawn_big_stack<T: Send + 'static>(
    name: String,
    f: impl FnOnce() -> T + Send + 'static,
) -> io::Result<JoinHandle<T>> {
    thread::Builder::new()
        .name(name)
        .stack_size(BIG_STACK_BYTES)
        .spawn(move || {
            mark();
            f()
        })
}

/// [`spawn_big_stack`] inside a [`thread::scope`], for work that borrows from its caller.
pub fn scoped_big_stack<'scope, 'env, T: Send + 'scope>(
    scope: &'scope Scope<'scope, 'env>,
    name: String,
    f: impl FnOnce() -> T + Send + 'scope,
) -> io::Result<ScopedJoinHandle<'scope, T>> {
    thread::Builder::new()
        .name(name)
        .stack_size(BIG_STACK_BYTES)
        .spawn_scoped(scope, move || {
            mark();
            f()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_big_stack_threads_are_marked() {
        assert!(!on_big_stack());
        let h = spawn_big_stack("t".into(), on_big_stack).unwrap();
        assert!(h.join().unwrap());
        let plain = thread::spawn(on_big_stack).join().unwrap();
        assert!(!plain);
        let scoped = thread::scope(|s| {
            scoped_big_stack(s, "s".into(), on_big_stack)
                .unwrap()
                .join()
                .unwrap()
        });
        assert!(scoped);
        assert!(!on_big_stack(), "the caller stays unmarked");
        assert_eq!(stack_room(), None);
    }

    #[test]
    fn stack_room_shrinks_as_the_stack_is_used() {
        fn burn(n: u32) -> usize {
            let buf = std::hint::black_box([n as u8; 64 * 1024]);
            if n == 0 {
                stack_room().unwrap() + usize::from(buf[0])
            } else {
                burn(n - 1) + usize::from(buf[1])
            }
        }
        let (fresh, deep) = spawn_big_stack("room".into(), || (stack_room().unwrap(), burn(16)))
            .unwrap()
            .join()
            .unwrap();
        assert!(
            fresh <= BIG_STACK_BYTES && fresh > BIG_STACK_BYTES - (64 << 10),
            "{fresh}"
        );
        assert!(fresh - deep >= 16 * 64 * 1024, "{fresh} {deep}");
    }

    #[test]
    fn big_stack_threads_hold_more_than_the_default() {
        // At least 4 MiB of frames (64 KiB a level; a default 2 MiB std thread would abort).
        fn deep(n: u32) -> u32 {
            let buf = std::hint::black_box([n as u8; 64 * 1024]);
            if n == 0 {
                u32::from(buf[0])
            } else {
                deep(n - 1).wrapping_add(u32::from(buf[1]))
            }
        }
        let levels = (BIG_STACK_BYTES / (64 * 1024) / 4) as u32;
        let h = spawn_big_stack("deep".into(), move || deep(levels)).unwrap();
        let _ = h.join().unwrap();
    }
}
