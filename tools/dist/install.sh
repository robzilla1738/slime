#!/bin/sh
# 1-command POSIX installer for Slime (macOS arm64/x86_64, Linux arm64/x86_64).
# Usage: curl -fsSL https://github.com/robzilla1738/slime/releases/download/v0.0.7/install.sh | sh
set -eu

VERSION="${SLIME_VERSION:-0.0.7}"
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

archive="slime-${VERSION}-${target}.tar.gz"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "Downloading ${BASE_URL}/${archive} ..."
curl -fsSL "${BASE_URL}/${archive}" -o "${tmp}/${archive}"
curl -fsSL "${BASE_URL}/${archive}.sha256" -o "${tmp}/${archive}.sha256"

if command -v sha256sum >/dev/null 2>&1; then
  (cd "$tmp" && sha256sum -c "${archive}.sha256")
elif command -v shasum >/dev/null 2>&1; then
  (cd "$tmp" && shasum -a 256 -c "${archive}.sha256")
else
  echo "Missing sha256sum or shasum for integrity verification" >&2
  exit 1
fi

mkdir -p "$INSTALL_DIR" "$BIN_DIR"
tar -xzf "${tmp}/${archive}" -C "$INSTALL_DIR" --strip-components=1
ln -sf "${INSTALL_DIR}/bin/slime" "${BIN_DIR}/slime"

echo "Installed Slime ${VERSION} to ${INSTALL_DIR} (linked ${BIN_DIR}/slime)."
case ":${PATH}:" in
  *":${BIN_DIR}:"*) ;;
  *) echo "Add ${BIN_DIR} to PATH: export PATH=\"${BIN_DIR}:\$PATH\"" ;;
esac
