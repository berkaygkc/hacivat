//! `xtask bundle-macos`: wraps a built `hacivat` binary into a minimal, unsigned `Hacivat.app`
//! for development on macOS (## m4b-demofix-4 (F19)).
//!
//! ```text
//! cargo xtask bundle-macos [--bin <binary>] [--out <dir>] [--no-icon] [--force]
//! ```
//!
//! A bare binary has no bundle: the menu bar names the process ("hacivat"), and macOS keeps
//! its preferences under the executable's name. The bundle gives it the product's name and
//! identity, as the release `.app` has them (`packaging/Packager.toml`):
//!
//! - `CFBundleName` and `CFBundleDisplayName` "Hacivat"; `CFBundleIdentifier`
//!   `dev.hacivat.Hacivat`, the identity of the app's data folder
//!   (`directories::ProjectDirs::from("dev", "hacivat", "Hacivat")`, `hacivat-settings`) and of
//!   the release bundle;
//! - `LSMinimumSystemVersion` read from the `[macos] minimumSystemVersion` of
//!   `packaging/Packager.toml`, so the two never disagree;
//! - `NSHighResolutionCapable` and `NSSupportsAutomaticGraphicsSwitching`;
//! - the icon, `Hacivat.icns`, resized with the `image` crate and packed by macOS's
//!   `iconutil` from the committed `packaging/icons/hacivat-512.png`; without `iconutil` (or
//!   with `--no-icon`) the bundle has no icon, and says so.
//!
//! `--bin` defaults to `<target dir>/release/hacivat` (the target dir is `CARGO_TARGET_DIR`, else
//! `target/`); `--out` defaults to the binary's folder, so the bundle lands next to it inside
//! the target dir: `<target dir>/release/Hacivat.app`. An existing bundle there is replaced only when this
//! command wrote it (its Info.plist has `HacivatDevBundle`; else `--force`), and a binary
//! inside that bundle is refused (## m4b-demofix-4 (F19 fix round 1, M4)).
//! Nothing is signed. Exit 0 when the bundle was written, 2 on an error.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, bail};

/// The bundle's name, also its folder's (`Hacivat.app`).
pub const BUNDLE_NAME: &str = "Hacivat";
/// The bundle identifier: the app's data folder's and the release bundle's.
pub const BUNDLE_ID: &str = "dev.hacivat.Hacivat";
/// The executable inside the bundle (`Contents/MacOS/hacivat`).
pub const EXECUTABLE: &str = "hacivat";

/// What to bundle and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opts {
    pub bin: PathBuf,
    pub out: PathBuf,
    pub icon: bool,
    // ## m4b-demofix-4 (F19 fix round 1, M4)
    /// Replace a `Hacivat.app` this command did not write (no [`DEV_MARKER`]).
    pub force: bool,
}

// ## m4b-demofix-4 (F19 fix round 1, M4)
/// The Info.plist key that marks a bundle this command wrote: only such a bundle is replaced
/// without `--force` (`--out /Applications` never deletes an installed Hacivat).
pub const DEV_MARKER: &str = "HacivatDevBundle";

/// What a bundle got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundled {
    pub app: PathBuf,
    /// The icon, or why the bundle has none.
    pub icon: Result<PathBuf, String>,
}

pub fn run() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(2).collect();
    let root = crate::workspace_root();
    let result = parse_args(&args, &root).and_then(|opts| bundle(&opts, &root));
    match result {
        Ok(done) => {
            println!("bundled {}", done.app.display());
            match &done.icon {
                Ok(icns) => println!("icon    {}", icns.display()),
                Err(why) => println!("icon    none ({why})"),
            }
            println!("open it with: open {}", done.app.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("bundle-macos: {e:#}");
            ExitCode::from(2)
        }
    }
}

/// The options for `args` (the words after `bundle-macos`).
pub fn parse_args(args: &[String], root: &Path) -> Result<Opts> {
    let mut bin: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut icon = true;
    let mut force = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--bin" => bin = Some(it.next().context("--bin needs a path")?.into()),
            "--out" => out = Some(it.next().context("--out needs a folder")?.into()),
            "--no-icon" => icon = false,
            "--force" => force = true,
            other => bail!(
                "unknown argument {other:?}\nusage: cargo xtask bundle-macos [--bin <binary>] \
                 [--out <dir>] [--no-icon] [--force]"
            ),
        }
    }
    let bin = bin.unwrap_or_else(|| {
        std::env::var_os("CARGO_TARGET_DIR")
            .map_or_else(|| root.join("target"), PathBuf::from)
            .join("release")
            .join(EXECUTABLE)
    });
    let out = match out {
        Some(out) => out,
        None => bin
            .parent()
            .map(Path::to_path_buf)
            .context("the binary has no folder")?,
    };
    Ok(Opts {
        bin,
        out,
        icon,
        force,
    })
}

/// Writes `<opts.out>/Hacivat.app` around `opts.bin`, the version and minimum macOS read from
/// the repository at `root`.
pub fn bundle(opts: &Opts, root: &Path) -> Result<Bundled> {
    let meta = std::fs::metadata(&opts.bin)
        .with_context(|| format!("no binary at {} (build it first)", opts.bin.display()))?;
    if !meta.is_file() {
        bail!("{} is not a file", opts.bin.display());
    }
    let version = workspace_version(root)?;
    let min_macos = minimum_macos(root)?;
    let app = opts.out.join(format!("{BUNDLE_NAME}.app"));
    // ## m4b-demofix-4 (F19 fix round 1, M4): never the binary's own bundle, and never a
    // bundle this command did not write unless told to.
    if let (Ok(bin), Ok(app_dir)) = (
        std::fs::canonicalize(&opts.bin),
        std::fs::canonicalize(&app),
    ) && bin.starts_with(&app_dir)
    {
        bail!(
            "the binary {} lies inside {}, which bundling replaces; build it elsewhere",
            opts.bin.display(),
            app.display()
        );
    }
    if app.symlink_metadata().is_ok() {
        if !opts.force && !is_dev_bundle(&app) {
            bail!(
                "{} exists and is not a development bundle of this command; pass --force to \
                 replace it",
                app.display()
            );
        }
        std::fs::remove_dir_all(&app).with_context(|| format!("remove {}", app.display()))?;
    }
    let contents = app.join("Contents");
    let macos = contents.join("MacOS");
    let resources = contents.join("Resources");
    for dir in [&macos, &resources] {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let exe = macos.join(EXECUTABLE);
    std::fs::copy(&opts.bin, &exe).with_context(|| format!("copy to {}", exe.display()))?;
    // The notices ship in every bundle (M3a Task 1a, as `packaging/Packager.toml` does).
    let notices = root.join("THIRD_PARTY_NOTICES.md");
    if notices.is_file() {
        std::fs::copy(&notices, resources.join("THIRD_PARTY_NOTICES.md"))
            .context("copy THIRD_PARTY_NOTICES.md")?;
    }
    let icon = if opts.icon {
        build_icns(
            &root.join("packaging/icons/hacivat-512.png"),
            &resources.join(format!("{BUNDLE_NAME}.icns")),
        )
    } else {
        Err("--no-icon".to_string())
    };
    let plist = info_plist(&version, &min_macos, icon.is_ok());
    std::fs::write(contents.join("Info.plist"), plist).context("write Info.plist")?;
    std::fs::write(contents.join("PkgInfo"), "APPL????").context("write PkgInfo")?;
    Ok(Bundled { app, icon })
}

/// The bundle's `Info.plist`.
pub fn info_plist(version: &str, min_macos: &str, icon: bool) -> String {
    let mut keys: Vec<(&str, Value<'_>)> = vec![
        ("CFBundleDevelopmentRegion", Value::Str("en")),
        ("CFBundleDisplayName", Value::Str(BUNDLE_NAME)),
        ("CFBundleExecutable", Value::Str(EXECUTABLE)),
        ("CFBundleIdentifier", Value::Str(BUNDLE_ID)),
        ("CFBundleInfoDictionaryVersion", Value::Str("6.0")),
        ("CFBundleName", Value::Str(BUNDLE_NAME)),
        ("CFBundlePackageType", Value::Str("APPL")),
        ("CFBundleShortVersionString", Value::Str(version)),
        ("CFBundleVersion", Value::Str(version)),
        (
            "LSApplicationCategoryType",
            Value::Str("public.app-category.developer-tools"),
        ),
        ("LSMinimumSystemVersion", Value::Str(min_macos)),
        ("NSHighResolutionCapable", Value::Bool(true)),
        ("NSPrincipalClass", Value::Str("NSApplication")),
        ("NSSupportsAutomaticGraphicsSwitching", Value::Bool(true)),
        // ## m4b-demofix-4 (F19 fix round 1, M4)
        (DEV_MARKER, Value::Bool(true)),
    ];
    keys.sort_by_key(|(k, _)| *k);
    if icon {
        keys.push(("CFBundleIconFile", Value::Str(BUNDLE_NAME)));
        keys.sort_by_key(|(k, _)| *k);
    }
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n",
    );
    for (key, value) in keys {
        out.push_str(&format!("\t<key>{}</key>\n", xml_escape(key)));
        match value {
            Value::Str(s) => out.push_str(&format!("\t<string>{}</string>\n", xml_escape(s))),
            Value::Bool(true) => out.push_str("\t<true/>\n"),
            Value::Bool(false) => out.push_str("\t<false/>\n"),
        }
    }
    out.push_str("</dict>\n</plist>\n");
    out
}

// ## m4b-demofix-4 (F19 fix round 1, M4)
/// Whether `app` is a bundle this command wrote: its Info.plist carries [`DEV_MARKER`] set to
/// true.
fn is_dev_bundle(app: &Path) -> bool {
    std::fs::read_to_string(app.join("Contents/Info.plist"))
        .is_ok_and(|plist| plist.contains(&format!("<key>{DEV_MARKER}</key>\n\t<true/>")))
}

/// A plist value this bundle uses.
enum Value<'a> {
    Str(&'a str),
    Bool(bool),
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The `hacivat` binary crate's version (`crates/bin/hacivat/Cargo.toml`).
pub fn workspace_version(root: &Path) -> Result<String> {
    let path = root.join("crates/bin/hacivat/Cargo.toml");
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let doc: toml::Table = toml::from_str(&text).context("crates/bin/hacivat/Cargo.toml")?;
    doc.get("package")
        .and_then(|p| p.get("version"))
        .and_then(toml::Value::as_str)
        .map(str::to_string)
        .context("crates/bin/hacivat/Cargo.toml has no package.version")
}

/// The release bundle's minimum macOS (`[macos] minimumSystemVersion` of
/// `packaging/Packager.toml`).
pub fn minimum_macos(root: &Path) -> Result<String> {
    let path = root.join("packaging/Packager.toml");
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let doc: toml::Table = toml::from_str(&text).context("packaging/Packager.toml")?;
    doc.get("macos")
        .and_then(|m| m.get("minimumSystemVersion"))
        .and_then(toml::Value::as_str)
        .map(str::to_string)
        .context("packaging/Packager.toml has no [macos] minimumSystemVersion")
}

/// The iconset sizes `iconutil` reads, as (file name, pixels), up to the source's 512 px (no
/// upscaled 1024 px entry).
const ICONSET: [(&str, u32); 9] = [
    ("icon_16x16.png", 16),
    ("icon_16x16@2x.png", 32),
    ("icon_32x32.png", 32),
    ("icon_32x32@2x.png", 64),
    ("icon_128x128.png", 128),
    ("icon_128x128@2x.png", 256),
    ("icon_256x256.png", 256),
    ("icon_256x256@2x.png", 512),
    ("icon_512x512.png", 512),
];

/// Builds `icns` from the square PNG `source` through an iconset in a fresh temporary folder,
/// removed afterwards (## m4b-demofix-4 (F19 fix round 1, M4): never one next to the output,
/// which may be the user's). `Err` says why there is no icon.
fn build_icns(source: &Path, icns: &Path) -> Result<PathBuf, String> {
    let img = image::open(source).map_err(|e| format!("{}: {e}", source.display()))?;
    let scratch = tempfile::tempdir().map_err(|e| format!("temporary folder: {e}"))?;
    let set = scratch.path().join(format!("{BUNDLE_NAME}.iconset"));
    std::fs::create_dir_all(&set).map_err(|e| format!("{}: {e}", set.display()))?;
    let made = (|| {
        for (name, px) in ICONSET {
            img.resize_exact(px, px, image::imageops::FilterType::Lanczos3)
                .save(set.join(name))
                .map_err(|e| format!("{name}: {e}"))?;
        }
        let status = Command::new("iconutil")
            .arg("-c")
            .arg("icns")
            .arg(&set)
            .arg("-o")
            .arg(icns)
            .status()
            .map_err(|e| format!("iconutil: {e}"))?;
        if status.success() {
            Ok(icns.to_path_buf())
        } else {
            Err(format!("iconutil failed ({status})"))
        }
    })();
    drop(scratch);
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plist_names_the_product_and_matches_the_release_bundle() {
        let root = crate::workspace_root();
        let min = minimum_macos(&root).unwrap();
        // The release bundle's identity (`packaging/Packager.toml`).
        let packager = std::fs::read_to_string(root.join("packaging/Packager.toml")).unwrap();
        assert!(packager.contains(&format!("identifier = \"{BUNDLE_ID}\"")));
        assert!(packager.contains(&format!("productName = \"{BUNDLE_NAME}\"")));
        let plist = info_plist("1.2.3", &min, false);
        for want in [
            "<key>CFBundleName</key>\n\t<string>Hacivat</string>",
            "<key>CFBundleDisplayName</key>\n\t<string>Hacivat</string>",
            "<key>CFBundleIdentifier</key>\n\t<string>dev.hacivat.Hacivat</string>",
            "<key>CFBundleExecutable</key>\n\t<string>hacivat</string>",
            "<key>CFBundleShortVersionString</key>\n\t<string>1.2.3</string>",
            "<key>NSHighResolutionCapable</key>\n\t<true/>",
            "<key>NSSupportsAutomaticGraphicsSwitching</key>\n\t<true/>",
        ] {
            assert!(plist.contains(want), "{want}\n{plist}");
        }
        assert!(plist.contains(&format!(
            "<key>LSMinimumSystemVersion</key>\n\t<string>{min}</string>"
        )));
        assert!(!plist.contains("CFBundleIconFile"));
        assert!(info_plist("1", &min, true).contains("<key>CFBundleIconFile</key>"));
    }

    #[test]
    fn a_binary_is_wrapped_into_a_bundle() {
        let root = crate::workspace_root();
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("hacivat");
        std::fs::write(&bin, b"#!/bin/sh\n").unwrap();
        let opts = parse_args(
            &[
                "--bin".into(),
                bin.display().to_string(),
                "--no-icon".into(),
            ],
            &root,
        )
        .unwrap();
        assert_eq!(opts.out, dir.path());
        let done = bundle(&opts, &root).unwrap();
        assert_eq!(done.app, dir.path().join("Hacivat.app"));
        let contents = done.app.join("Contents");
        assert_eq!(
            std::fs::read(contents.join("MacOS/hacivat")).unwrap(),
            b"#!/bin/sh\n"
        );
        let plist = std::fs::read_to_string(contents.join("Info.plist")).unwrap();
        assert!(plist.contains("dev.hacivat.Hacivat"));
        assert!(done.icon.is_err());
        // Bundling again replaces the bundle.
        bundle(&opts, &root).unwrap();
        assert!(contents.join("Info.plist").is_file());
    }

    #[test]
    fn a_missing_binary_or_a_bad_flag_is_an_error() {
        let root = crate::workspace_root();
        let dir = tempfile::tempdir().unwrap();
        let opts = Opts {
            bin: dir.path().join("nope"),
            out: dir.path().to_path_buf(),
            icon: false,
            force: false,
        };
        assert!(bundle(&opts, &root).is_err());
        assert!(parse_args(&["--sign".into()], &root).is_err());
        assert!(parse_args(&["--bin".into()], &root).is_err());
    }

    // ## m4b-demofix-4 (F19 fix round 1, M4)
    /// A `Hacivat.app` this command did not write (an installed one) is never replaced without
    /// `--force`; one it wrote is; a binary inside the bundle is refused before anything is
    /// deleted; the iconset never lands next to the output.
    #[test]
    fn bundling_deletes_only_its_own_output() {
        let root = crate::workspace_root();
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("hacivat");
        std::fs::write(&bin, b"#!/bin/sh\n").unwrap();
        let opts = |force: bool| Opts {
            bin: bin.clone(),
            out: dir.path().to_path_buf(),
            icon: false,
            force,
        };
        // An installed bundle (no marker).
        let installed = dir.path().join("Hacivat.app/Contents");
        std::fs::create_dir_all(&installed).unwrap();
        std::fs::write(installed.join("Info.plist"), "<plist><dict></dict></plist>").unwrap();
        std::fs::write(installed.join("keep"), b"user data").unwrap();
        let refused = bundle(&opts(false), &root).unwrap_err().to_string();
        assert!(refused.contains("--force"), "{refused}");
        assert!(
            installed.join("keep").is_file(),
            "the installed bundle is untouched"
        );
        // With --force it goes; the new bundle carries the marker and is replaced freely.
        bundle(&opts(true), &root).unwrap();
        assert!(!installed.join("keep").exists());
        let plist = std::fs::read_to_string(installed.join("Info.plist")).unwrap();
        assert!(
            plist.contains("<key>HacivatDevBundle</key>\n\t<true/>"),
            "{plist}"
        );
        bundle(&opts(false), &root).unwrap();
        // A binary inside the bundle: refused, and the bundle (and the binary) stay.
        let inner = installed.join("MacOS/hacivat");
        let inside = Opts {
            bin: inner.clone(),
            ..opts(true)
        };
        let refused = bundle(&inside, &root).unwrap_err().to_string();
        assert!(refused.contains("inside"), "{refused}");
        assert!(inner.is_file());
        // An iconset of the user's next to the output survives an icon build.
        let user_set = dir.path().join("Hacivat.iconset");
        std::fs::create_dir_all(&user_set).unwrap();
        std::fs::write(user_set.join("mine.png"), b"x").unwrap();
        bundle(
            &Opts {
                icon: true,
                ..opts(false)
            },
            &root,
        )
        .unwrap();
        assert!(user_set.join("mine.png").is_file());
    }
}
