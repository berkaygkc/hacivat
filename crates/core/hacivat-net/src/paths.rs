//! Local file paths a connection names (TLS files, approved roots): the one rule for a path
//! that is never a local file (M2a final-fix round 2, N2), and a probe tests use to prove
//! such a path is never touched.

use std::path::{Component, Path, PathBuf, Prefix};

/// Whether `path` names another machine or the NT object namespace, on any OS: it starts with
/// two separators (`\\host\share`, `//host/share`, which covers `\\?\UNC\` and `\\.\`), with
/// `\??\`, or it has a UNC, device or `GLOBALROOT` prefix. Opening one on Windows can send the
/// user's credentials (an NTLM hash) to a host, so it is refused before any file system call:
/// no open, no `metadata`, no `canonicalize`. On Windows a parsed prefix decides, so a verbatim
/// disk path (`\\?\C:\…`) is local.
pub fn is_network_path(path: &Path) -> bool {
    // Where the system parses a prefix (Windows), its kind decides: a verbatim disk path
    // (`\\?\C:\…`) is local even though it starts with two separators.
    if let Some(Component::Prefix(p)) = path.components().next() {
        return match p.kind() {
            Prefix::DeviceNS(_) | Prefix::UNC(..) | Prefix::VerbatimUNC(..) => true,
            Prefix::Verbatim(name) => name.eq_ignore_ascii_case("GLOBALROOT"),
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) => false,
        };
    }
    // No prefix (every path on Unix): a share spelled `\\server` or `//server`, or the NT
    // object namespace `\??\`, is refused by its text.
    let text = path.to_string_lossy();
    let sep = |c: Option<char>| matches!(c, Some('/' | '\\'));
    let mut chars = text.chars();
    let (a, b, c, d) = (chars.next(), chars.next(), chars.next(), chars.next());
    (sep(a) && sep(b)) || (sep(a) && b == Some('?') && c == Some('?') && sep(d))
}

// ## m2b-t12-profiles
/// The local file a profile's path names: the one path every reader opens (TLS files; the SSH
/// key files from Task 14 on) and Validate's approved-roots check canonicalises, so the
/// checked file is the opened file (T12 review M1). A leading `~` component is the user's home
/// directory. `None` for a share or a device, as typed or once `~` is expanded (a home folder
/// on a share; review M2), and for `~` without a home directory. No file system call.
pub fn local_path(path: &Path) -> Option<PathBuf> {
    if is_network_path(path) {
        return None;
    }
    let expanded = match path.strip_prefix("~") {
        Ok(rest) => std::env::home_dir()?.join(rest),
        Err(_) => path.to_path_buf(),
    };
    (!is_network_path(&expanded)).then_some(expanded)
}

// ## m5-t00b-root-compare (plan PF-22, the m4b-ci-fix-2 note)
/// Whether `path` is `root` or lies under it, by the text alone (no file system call), with
/// names compared as the platform's file systems compare them: on Windows a name matches in
/// any ASCII case (`C:\Users\Me\x.db` lies under `c:\users\me`), elsewhere byte for byte
/// (as [`Path::starts_with`]). Whole parts only: `/home/me2` is not under `/home/me`. Other
/// letters compare exactly (a root in another case of `Ş` is only found by the canonical
/// check), as the scripts' Windows name match does (M4b T7).
///
/// For a live check that only says something early (the connection dialog's approved-roots
/// sentence); a decision that guards a file stays on canonical paths (Validate). The folding
/// is a guess about the file system: a Windows folder can be made case-sensitive (a
/// per-directory NTFS flag), and there `C:\Data\X` and `C:\data\x` are different folders that
/// this check takes for one. Advisory only: Validate's canonical verdict decides.
pub fn is_within(path: &Path, root: &Path) -> bool {
    within(path, root, cfg!(windows))
}

/// [`is_within`] with the case rule given: `fold` matches names in any ASCII case.
fn within(path: &Path, root: &Path, fold: bool) -> bool {
    let mut parts = path.components();
    root.components().all(|r| {
        parts
            .next()
            .is_some_and(|p| same_name(p.as_os_str(), r.as_os_str(), fold))
    })
}

/// Two names alike: byte for byte, or with `fold` in any ASCII case (machine text: never a
/// locale's casing). A name that is not Unicode compares byte for byte.
fn same_name(a: &std::ffi::OsStr, b: &std::ffi::OsStr, fold: bool) -> bool {
    if a == b {
        return true;
    }
    fold && matches!((a.to_str(), b.to_str()), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b))
}
// ## end m5-t00b-root-compare

/// A record of the paths the connect stack's file readers touched, for tests that prove a
/// refused path is never opened (N2). Off by default: [`note`](fs_probe::note) records nothing
/// until a test calls [`enable`](fs_probe::enable), so the app never accumulates paths.
#[doc(hidden)]
pub mod fs_probe {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, PoisonError};

    static ENABLED: AtomicBool = AtomicBool::new(false);
    static TOUCHED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    /// Starts recording (process-wide; tests filter by their own unique paths).
    pub fn enable() {
        ENABLED.store(true, Ordering::SeqCst);
    }

    /// Records that a reader is about to touch `path` (open, `metadata`, `canonicalize`).
    pub fn note(path: &Path) {
        if ENABLED.load(Ordering::SeqCst) {
            TOUCHED
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(path.to_path_buf());
        }
    }

    /// Every path recorded so far.
    pub fn touched() -> Vec<PathBuf> {
        TOUCHED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_and_devices_are_network_paths_local_files_are_not() {
        for p in [
            r"\\attacker\s\ca.pem",
            "//host/s/ca.pem",
            r"\\?\UNC\h\s\x",
            r"\??\x",
            r"\\.\pipe\x",
            r"\/srv/share",
            "/\\host",
        ] {
            assert!(is_network_path(Path::new(p)), "{p}");
        }
        for p in [
            "/etc/ssl/ca.pem",
            "ca.pem",
            "./ca.pem",
            "C:/certs/ca.pem",
            "",
        ] {
            assert!(!is_network_path(Path::new(p)), "{p}");
        }
    }

    /// A verbatim disk path is local on Windows (it starts with two separators, which the
    /// text rule alone took for a share: a Windows CI failure in the SQLite driver).
    #[cfg(windows)]
    #[test]
    fn a_verbatim_disk_path_is_local_on_windows() {
        assert!(!is_network_path(Path::new(r"\\?\C:\data\a.db")));
        assert!(is_network_path(Path::new(r"\\?\UNC\h\s\a.db")));
        assert!(is_network_path(Path::new(r"\\?\GLOBALROOT\Device\x")));
    }

    // ## m2b-t12-profiles
    #[test]
    fn local_paths_expand_the_home_folder_and_refuse_shares() {
        let home = std::env::home_dir();
        assert_eq!(
            local_path(Path::new("~/.ssh/id_ed25519")),
            home.as_ref().map(|h| h.join(".ssh/id_ed25519"))
        );
        assert_eq!(local_path(Path::new("~")), home.map(|h| h.join("")));
        for p in ["/etc/ssl/ca.pem", "ca.pem", "~user/x", "a/~/b"] {
            assert_eq!(local_path(Path::new(p)), Some(PathBuf::from(p)), "{p}");
        }
        for p in [r"\\host\s\x", "//host/s/x", r"\??\x", r"\\.\pipe\x"] {
            assert_eq!(local_path(Path::new(p)), None, "{p}");
        }
    }

    // ## m5-t00b-root-compare (PF-22)
    /// The connection dialog's live approved-roots check compared a path with a root byte for
    /// byte, so on Windows `C:\Users\Me\x.sqlite` was "outside" a root written `c:\users\me`
    /// (the canonical check, which wins once Validate runs, said inside). Simulated paths on
    /// every OS (the folding rule itself), and the real rule on Windows.
    #[test]
    fn windows_live_root_compare_ignores_case() {
        let w = |p: &str, r: &str, fold: bool| within(Path::new(p), Path::new(r), fold);
        // Folded (Windows): any case, whole parts only.
        assert!(w("/Users/Me/data/x.sqlite", "/users/me", true));
        assert!(w("/USERS/ME", "/users/me/", true));
        assert!(w("/Users/Şule/x.db", "/users/ŞULE", true));
        assert!(
            !w("/Users/Şule/x.db", "/users/şule", true),
            "ASCII letters only"
        );
        assert!(!w("/Users/Meta/x.db", "/users/me", true));
        assert!(!w("/Users/x.db", "/users/me", true));
        // Byte for byte (elsewhere).
        assert!(!w("/Users/Me/data/x.sqlite", "/users/me", false));
        assert!(w("/users/me/x.db", "/users/me", false));
        assert!(!w("/home/me2/x.db", "/home/me", false));
        // The platform's own rule.
        assert_eq!(
            is_within(Path::new("/Users/Me/x.db"), Path::new("/users/me")),
            cfg!(windows)
        );
        assert!(is_within(
            Path::new("/users/me/x.db"),
            Path::new("/users/me")
        ));
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_path_under_a_root_in_another_case_is_within() {
        assert!(is_within(
            Path::new(r"C:\Users\Me\data\x.sqlite"),
            Path::new(r"c:\users\me")
        ));
        assert!(is_within(
            Path::new("C:/Users/Me/data/x.sqlite"),
            Path::new(r"C:\USERS\ME\")
        ));
        assert!(!is_within(
            Path::new(r"D:\Users\Me\x.sqlite"),
            Path::new(r"c:\users\me")
        ));
    }
    // ## end m5-t00b-root-compare
}
