#!/usr/bin/env bash
# Linux: UNSIGNED AppImage + .deb (cargo-packager 0.11 has no .rpm format). CI never signs (L13);
# release packages are minisigned afterwards on the PO's Mac with packaging/sign-artifacts.sh.
# usage: packaging/package-linux.sh <version>
set -euo pipefail
umask 022
VERSION="${1:?usage: package-linux.sh <version>}"
cd "$(dirname "$0")/.."
ROOT="$PWD"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
OUT="$TARGET_DIR/packager/$VERSION"
rm -rf "$OUT"; mkdir -p "$OUT"
cargo build --release --locked -p hacivat
cp "$TARGET_DIR/release/hacivat" "$OUT/"
CFG="$ROOT/packaging/.Packager.generated.toml"
trap 'rm -f "$CFG"' EXIT
# ## m3b-ci (controller fix): `#linux-only# ` lines (the square PNG icons the AppImage requires)
# are enabled for Linux only; the macOS and Windows scripts leave them as comments.
sed -e "s/@VERSION@/$VERSION/" -e '/@SIGNING_IDENTITY@/d' -e 's/^#linux-only# //' \
  packaging/Packager.toml > "$CFG"
grep -q '^icons = ' "$CFG" || { echo "package-linux.sh: no icons line in $CFG" >&2; exit 1; }
# ## m5-ci-appimage (controller fix): a new appimagetool "continuous" build (2026-12-01) refuses an
# AppDir whose AppRun is not at least 0755. cargo-packager 0.11 downloads the tauri-apps AppRun into
# its tools cache (<cache-dir>/.cargo-packager/AppImage/AppRun-<arch>), chmods it 0764 and `cp`s it
# into the AppDir, so even with umask 022 AppRun ends up 0744. cargo-packager skips the download when
# the cached file exists and `cp` keeps the source mode, so we pre-seed that cache with the same
# upstream binary (sha256 pinned) at mode 0755. The AppRun is then 0755 for users as well.
case "$(uname -m)" in
  x86_64) APPRUN_ARCH=x86_64; APPRUN_SHA=f30140a43a0a59e46db21bdefdf749b9e9f2c6946e92afabbacf98b8ae73fb4f ;;
  aarch64) APPRUN_ARCH=aarch64; APPRUN_SHA=072f17c0895a85c490282fe5395c5007e5fc75da727e553b3b8fb680feb11578 ;;
  *) echo "package-linux.sh: unsupported arch $(uname -m)" >&2; exit 1 ;;
esac
APPIMAGE_TOOLS="${XDG_CACHE_HOME:-$HOME/.cache}/.cargo-packager/AppImage"
mkdir -p "$APPIMAGE_TOOLS"
APPRUN_TMP="$(mktemp)"
curl -fsSL --retry 3 -o "$APPRUN_TMP" \
  "https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-$APPRUN_ARCH"
echo "$APPRUN_SHA  $APPRUN_TMP" | sha256sum -c - >/dev/null \
  || { echo "package-linux.sh: AppRun-$APPRUN_ARCH sha256 mismatch" >&2; rm -f "$APPRUN_TMP"; exit 1; }
install -m 0755 "$APPRUN_TMP" "$APPIMAGE_TOOLS/AppRun-$APPRUN_ARCH"
rm -f "$APPRUN_TMP"
cargo packager -c "$CFG" --formats appimage,deb --out-dir "$OUT"
echo "done (unsigned): $OUT"
