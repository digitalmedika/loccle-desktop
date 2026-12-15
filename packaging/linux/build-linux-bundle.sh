#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

VERSION="$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)"
ARCH="$(uname -m)"
BUNDLE_NAME="loccle-desktop-${VERSION}-linux-${ARCH}"
DIST_DIR="$ROOT/dist"
STAGE_DIR="$(mktemp -d)"
trap 'rm -rf "$STAGE_DIR"' EXIT

echo "Building release binary (loccle-desktop ${VERSION}, ${ARCH})..."
cargo build --release --locked

BIN="$ROOT/target/release/loccle-desktop"
if [[ ! -x "$BIN" ]]; then
    echo "Release binary missing at $BIN" >&2
    exit 1
fi

echo "Verifying CLI flags..."
"$BIN" --version
"$BIN" --check-deps

if command -v ldd >/dev/null 2>&1; then
    if ldd "$BIN" | grep -q "not found"; then
        echo "Unresolved shared library dependencies detected:" >&2
        ldd "$BIN" | grep "not found" >&2
        exit 1
    fi
fi

PKG_ROOT="$STAGE_DIR/$BUNDLE_NAME"
install -Dm755 "$BIN" "$PKG_ROOT/bin/loccle-desktop"
install -Dm644 "$ROOT/packaging/linux/loccle-desktop.desktop" "$PKG_ROOT/share/applications/loccle-desktop.desktop"
install -Dm644 "$ROOT/packaging/linux/loccle-desktop.svg" "$PKG_ROOT/share/icons/hicolor/scalable/apps/loccle-desktop.svg"
install -Dm755 "$ROOT/packaging/linux/install.sh" "$PKG_ROOT/install.sh"
install -Dm755 "$ROOT/packaging/linux/uninstall.sh" "$PKG_ROOT/uninstall.sh"
install -Dm644 "$ROOT/README.md" "$PKG_ROOT/README.md"

mkdir -p "$DIST_DIR"
ARCHIVE="$DIST_DIR/${BUNDLE_NAME}.tar.gz"
tar -C "$STAGE_DIR" -czf "$ARCHIVE" "$BUNDLE_NAME"

if command -v sha256sum >/dev/null 2>&1; then
    (cd "$DIST_DIR" && sha256sum "$(basename "$ARCHIVE")" > "${BUNDLE_NAME}.tar.gz.sha256")
fi

echo "Created $ARCHIVE"
