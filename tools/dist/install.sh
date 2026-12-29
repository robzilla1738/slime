#!/bin/sh
# Slime toolchain installer. Custom release mirrors may provide additional targets.
# For local builds, set SLIME_DOWNLOAD_BASE to a file:// directory containing the archive and checksum.
set -eu

VERSION="${SLIME_VERSION:-0.0.10}"
INSTALL_DIR="${SLIME_INSTALL_DIR:-$HOME/.slime}"
BIN_DIR="${SLIME_BIN_DIR:-$HOME/.local/bin}"
BASE_URL="${SLIME_DOWNLOAD_BASE:-https://github.com/robzilla1738/slime/releases/download/v${VERSION}}"

os="$(uname -s)"
arch="$(uname -m)"
case "${os}_${arch}" in
  Darwin_arm64)   target="macos-arm64" ;;
  Darwin_x86_64)  target="macos-x86_64" ;;
  Linux_aarch64|Linux_arm64) target="linux-arm64" ;;
  Linux_x86_64)   target="linux-x86_64" ;;
  *)
    echo "Unsupported platform: ${os} ${arch}" >&2
    exit 1
    ;;
esac

case "${VERSION}:${target}" in
  0.0.8:macos-x86_64|0.0.8:linux-arm64|0.0.10:macos-x86_64|0.0.10:linux-arm64)
    if [ -z "${SLIME_DOWNLOAD_BASE:-}" ]; then
      echo "Slime v${VERSION} has no official ${target} toolchain. Release hosts are macos-arm64 and linux-x86_64. Build from source or set SLIME_DOWNLOAD_BASE to a trusted mirror with this target." >&2
      exit 1
    fi
    ;;
esac

if [ -e "$INSTALL_DIR" ] || [ -L "$INSTALL_DIR" ] || [ -e "$BIN_DIR/slime" ] || [ -L "$BIN_DIR/slime" ]; then
  echo "Refusing to overwrite $INSTALL_DIR or $BIN_DIR/slime. Choose a new SLIME_INSTALL_DIR and an unused link in SLIME_BIN_DIR." >&2
  exit 1
fi

archive="slime-${VERSION}-${target}.tar.gz"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "Downloading ${BASE_URL}/${archive} ..."
curl -fsSL "${BASE_URL}/${archive}" -o "${tmp}/${archive}"
curl -fsSL "${BASE_URL}/${archive}.sha256" -o "${tmp}/${archive}.sha256"

# A general checksum reader checks whichever names a list supplies. Require
# one entry for the downloaded file, including the exact version and target.
if ! awk -v archive="$archive" '
    NR != 1 || NF != 2 { exit 1 }
    {
        name = $2
        sub(/^\*/, "", name)
        sub(/^\.\//, "", name)
        if (name != archive) exit 1
    }
    END { if (NR != 1) exit 1 }
' "${tmp}/${archive}.sha256"; then
  echo "Expected one checksum for $archive" >&2
  exit 1
fi
if command -v sha256sum >/dev/null 2>&1; then
  (cd "$tmp" && sha256sum -c "${archive}.sha256")
elif command -v shasum >/dev/null 2>&1; then
  (cd "$tmp" && shasum -a 256 -c "${archive}.sha256")
else
  echo "Missing sha256sum or shasum for integrity verification" >&2
  exit 1
fi

mkdir "$tmp/staged"
tar -xzf "${tmp}/${archive}" -C "$tmp/staged" --strip-components=1
if [ ! -f "$tmp/staged/bin/slime" ] || [ ! -x "$tmp/staged/bin/slime" ]; then
  echo "Invalid $archive: missing executable bin/slime" >&2
  exit 1
fi

mkdir -p "$(dirname "$INSTALL_DIR")" "$BIN_DIR"
mkdir "$INSTALL_DIR"
cp -Rp "$tmp/staged/." "$INSTALL_DIR/"
ln -s "$(cd "$INSTALL_DIR" && pwd -P)/bin/slime" "$BIN_DIR/slime"

echo "Installed Slime ${VERSION} to ${INSTALL_DIR} (linked ${BIN_DIR}/slime)."
case ":${PATH}:" in
  *":${BIN_DIR}:"*) ;;
  *) echo "Add ${BIN_DIR} to PATH: export PATH=\"${BIN_DIR}:\$PATH\"" ;;
esac
