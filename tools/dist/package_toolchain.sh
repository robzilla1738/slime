#!/usr/bin/env bash
# Package stripped release `slime` binary + runtime headers/C shims + SKILL.md + SHA256SUMS
# into a < 15 MB offline toolchain tarball, optionally smoke-testing in an isolated temp dir.
set -euo pipefail

cd "$(dirname "$0")/../.."
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"

VERIFY=0
if [ "${1:-}" = "--verify" ]; then
  VERIFY=1
fi

host="$(uname -sm)"
case "$host" in
  "Darwin arm64")            target="macos-arm64" ;;
  "Darwin x86_64")           target="macos-x86_64" ;;
  "Linux x86_64")            target="linux-x86_64" ;;
  "Linux aarch64"|"Linux arm64") target="linux-arm64" ;;
  *) echo "Unsupported host: $host" >&2; exit 2 ;;
esac

compiler="./target/release/slime"
if [ ! -x "$compiler" ]; then
  echo "==> Building release slime CLI"
  cargo build -p slime-cli --release
fi

version="0.5.0"
name="slime-${version}-${target}"
work="$(mktemp -d "${TMPDIR:-/tmp}/slime-dist.XXXXXX")"
trap 'rm -rf "$work"' EXIT

root="${work}/${name}"
data="${root}/share/slime"
mkdir -p "${root}/bin" "${data}/runtime" "${data}/skills/slime"

install -m 755 "$compiler" "${root}/bin/slime"
if [ "$(uname -s)" = "Darwin" ]; then
  /usr/bin/strip -x "${root}/bin/slime"
  /usr/bin/codesign --force --sign - "${root}/bin/slime" >/dev/null 2>&1 || true
else
  strip "${root}/bin/slime"
fi

# Bundle runtime C headers/shims present in this checkout.
for rt in slime-rt-c slime-rt-native slime-rt-io slime-rt-tasks slime-rt-record slime-rt-checkpoint slime-rt-store slime-rt-app slime-rt-tls; do
  if [ -d "runtime/${rt}" ]; then
    mkdir -p "${data}/runtime/${rt}"
    for f in "runtime/${rt}"/*.h "runtime/${rt}"/*.c "runtime/${rt}"/*.hpp; do
      [ -f "$f" ] && cp "$f" "${data}/runtime/${rt}/"
    done
  fi
done
[ -f skills/slime/SKILL.md ] && cp skills/slime/SKILL.md "${data}/skills/slime/SKILL.md"
[ -f LICENSE ] && cp LICENSE "${root}/LICENSE"

# Generate SHA256SUMS inside archive root.
(
  cd "$root"
  find . -type f ! -name SHA256SUMS | sort | while read -r rel; do
    if command -v sha256sum >/dev/null 2>&1; then
      sha256sum "$rel"
    else
      shasum -a 256 "$rel"
    fi
  done > SHA256SUMS
)

out_dir="${work}/out"
mkdir -p "$out_dir"
tarball="${out_dir}/${name}.tar.gz"
tar -czf "$tarball" -C "$work" "$name"

size="$(wc -c < "$tarball" | tr -d ' ')"
mb="$(awk "BEGIN { printf \"%.2f\", ${size} / 1048576 }")"
echo "PACKAGED: ${name}.tar.gz (${size} bytes, ${mb} MiB)"
if [ "$size" -ge 15728640 ]; then
  echo "ERROR: archive exceeds 15 MiB budget (${size} bytes)" >&2
  exit 1
fi

if [ "$VERIFY" -eq 1 ]; then
  iso="$(mktemp -d "${TMPDIR:-/tmp}/slime-iso.XXXXXX")"
  trap 'rm -rf "$work" "$iso"' EXIT
  tar -xzf "$tarball" -C "$iso"
  mkdir -p "$iso/home" "$iso/tmp" "$iso/pkg/src"
  cat > "$iso/pkg/slime.toml" <<'EOF'
[package]
name = "iso_smoke"
version = "0.1.0"
edition = "2026"
[lib]
path = "src/lib.slime"
EOF
  cat > "$iso/pkg/src/lib.slime" <<'EOF'
pub fn add(a: i32, b: i32) -> i32 { a + b }
test "iso add" { assert add(20, 22) == 42 }
EOF
  bin="$iso/${name}/bin/slime"
  HOME="$iso/home" TMPDIR="$iso/tmp" "$bin" --version
  HOME="$iso/home" TMPDIR="$iso/tmp" "$bin" guide --section overview >/dev/null 2>&1 || \
    HOME="$iso/home" TMPDIR="$iso/tmp" "$bin" guide >/dev/null
  HOME="$iso/home" TMPDIR="$iso/tmp" "$bin" test "$iso/pkg"
  echo "ISOLATED_VERIFY: PASS"
fi
