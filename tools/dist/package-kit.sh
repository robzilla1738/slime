#!/usr/bin/env bash
# Produce a relocatable, self-contained (< 10 MB) offline Slime SDK tarball
# for the current host (Linux x86-64 or macOS ARM64) from a pinned git commit.
set -euo pipefail
cd "$(dirname "$0")/../.."

host="$(uname -sm)"
case "$host" in
  "Linux x86_64")
    platform="linux-x86_64"
    rust_target="x86_64-unknown-linux-gnu"
    platform_label="Linux"
    ;;
  "Darwin arm64")
    platform="macos-arm64"
    rust_target="aarch64-apple-darwin"
    platform_label="macOS"
    ;;
  *)
    echo "Unsupported host platform: $host (expected Linux x86_64 or Darwin arm64)" >&2
    exit 2
    ;;
esac

rev="$(git rev-parse HEAD)"
git diff --quiet HEAD -- || { echo "Build from a clean revision" >&2; exit 2; }
epoch="$(git show -s --format=%ct HEAD)"
work="$(mktemp -d "${TMPDIR:-/tmp}/slime-kit.XXXXXX")"
trap 'rm -rf "$work"' EXIT
git archive HEAD | tar xf - -C "$work"
out="$PWD/dist"
mkdir -p "$out"

# An explicit cargo target directory may hold cached third-party crates.
# Touch archived crate sources so a fresh revision always rebuilds cleanly.
target="${CARGO_TARGET_DIR:-$work/target}"
[[ "$target" = /* ]] || target="$PWD/$target"
cd "$work"
find crates -type f -exec touch {} +
encoder=
# The compiler dominates the kit. Optimize across crates only for this
# distribution build, keeping unwind support and all backends enabled.
export CARGO_PROFILE_RELEASE_LTO=fat CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
if [[ "$platform" == "linux-x86_64" ]]; then
  encoder="$work/kit-gzip"
  cc -std=c11 -Wall -Wextra -Werror -O2 tools/dist/kit-gzip.c -ldeflate -o "$encoder"
elif [[ "$platform" == "macos-arm64" ]]; then
  ld_flags=()
  if command -v brew >/dev/null 2>&1; then
    ld_prefix="$(brew --prefix libdeflate 2>/dev/null || true)"
    if [[ -n "$ld_prefix" && -f "$ld_prefix/include/libdeflate.h" ]]; then
      ld_flags=(-I"$ld_prefix/include" -L"$ld_prefix/lib" "-Wl,-rpath,$ld_prefix/lib")
    fi
  fi
  if cc -std=c11 -Wall -Wextra -Werror -O2 ${ld_flags[@]+"${ld_flags[@]}"} tools/dist/kit-gzip.c -ldeflate -o "$work/kit-gzip" 2>/dev/null; then
    encoder="$work/kit-gzip"
  fi
fi
compiler="$(CARGO_TARGET_DIR="$target" bash tools/dist/build-compiler.sh compact "$platform")"
version="$("$compiler" --version | awk '{print $2}')"
name="slime-$version-${rev:0:12}-$platform"
root="$work/$name"
data="$root/share/slime"
mkdir -p "$root/bin" "$data/tools" "$data/runtime/slime-rt-web"
bash tools/dist/stage-compiler.sh "$compiler" "$root" "$work" "$epoch"
install -m755 tools/dist/verify.sh "$root/bin/slime-verify"
install -m755 tools/dist/smoke.sh "$root/bin/slime-smoke"
install -m755 tools/dist/check-upgrade.sh "$root/bin/slime-check-upgrade"

cargo metadata --locked --offline --format-version 1 --filter-platform "$rust_target" |
  node tools/dist/notices.mjs "$root/NOTICES.txt" "$platform_label"

cp LICENSE docs/v0.3-{upgrade,offline-packages,mesh,wasm-memory,web-rendering}.md docs/v0.3-install.md docs/v0.3-debugging.md docs/errors.md "$root/"
cp -R tools/debug tools/text "$data/tools/"
install -m755 tools/test_std.sh "$data/tools/test_std.sh"
if [[ "$platform" == "linux-x86_64" ]]; then
  ldd "$root/bin/slime" | sed -E 's/ \(0x[0-9a-f]+\)//g' > "$root/dependencies.txt"
else
  (cd "$root" && otool -L bin/slime > dependencies.txt)
fi
cp tools/bundle_web.mjs "$data/tools/"
bash tools/dist/stage-runtime.sh "$data"
cp runtime/slime-rt-web/slime_*.mjs runtime/slime-rt-web/slime_compute.d.mts "$data/runtime/slime-rt-web/"
cp -R std examples "$data/"
mkdir -p "$data/packages" "$data/bench/v03"/{contracts,fixtures,oracles}
cp -R packages/{priority_queue,owned_index,stream_parser} "$data/packages/"
# Make share/slime/packages/stream_parser standalone when copied without sibling share/slime/std.
# Its only dependency is the self-contained JSON parser, so stage just that
# package instead of duplicating the whole standard library in the SDK.
mkdir -p "$data/packages/stream_parser/std"
cp std/slime.toml std/json.slime "$data/packages/stream_parser/std/"
python3 - "$data/packages/stream_parser" <<'PY'
import pathlib, sys
pkg = pathlib.Path(sys.argv[1])
for name, old, new in [
    ("slime.toml", "../../std", "std"),
    ("check.mjs", "../../std", "./std"),
]:
    p = pkg / name
    text = p.read_text()
    assert old in text, f"expected {old!r} in {p}"
    p.write_text(text.replace(old, new, 1))
PY
rm -f "$data/packages/stream_parser/slime.lock"
"$compiler" build "$data/packages/stream_parser" --offline --lib --target web --out "$work/stream-parser-lock" >/dev/null
cp bench/v03/contracts/w6_graph_pq.json "$data/bench/v03/contracts/"
cp bench/v03/fixtures/w6_{dev_graphs.json,development.mjs} "$data/bench/v03/fixtures/"
cp bench/v03/oracles/oracles.mjs "$data/bench/v03/oracles/"
printf '%s\n' "$rev" > "$root/revision"

if [[ "$platform" == "linux-x86_64" ]]; then
  node tools/dist/package-lens.mjs "$root" "$epoch"
else
  echo "Note: skipping W8 Lens SDK member embedding on $platform (bench/v03/w8/archive.mjs pins linux-x64)."
fi

python3 -B tools/dist/pack_archive.py sdk "$root" "$epoch" "$work/$name.tar.gz" "$encoder"

check="$(mktemp -d "${TMPDIR:-/tmp}/slime-kit-check.XXXXXX")"
trap 'rm -rf "$work" "$check"' EXIT
tar xzf "$work/$name.tar.gz" -C "$check"
"$check/$name/bin/slime-smoke"
bash tools/dist/verify-dispatch.sh "$check/$name/bin/slime"
mkdir -p "$out/symbols"
cp "$work/symbols/$name.tar.gz" "$work/symbols/$name.tar.gz.sha256" "$out/symbols/"
cp "$work/$name.tar.gz" "$work/$name.tar.gz.sha256" "$out/"
echo "$out/$name.tar.gz"
