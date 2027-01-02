#!/usr/bin/env bash
# Package stripped release `slime` binary + runtime headers/C shims + SKILL.md + SHA256SUMS
# into a < 15 MiB offline toolchain tarball, optionally smoke-testing in an isolated temp dir.
set -euo pipefail

dist_out=${SLIME_DIST_OUT:-}
if [[ -n "$dist_out" && "$dist_out" != /* ]]; then
  dist_out="$PWD/$dist_out"
fi
cd "$(dirname "$0")/../.."
# Honor the selected toolchain, including CI's pinned LLVM and Rust.
export PATH="$PATH:/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin"

profile=standard
if [[ ${1:-} == --compact ]]; then
  profile=compact
  shift
fi
with_clang=0
if [[ ${1:-} == --with-clang ]]; then
  with_clang=1
  shift
fi
mode=${1:-}
if (( $# > 1 )); then echo "Too many packaging arguments" >&2; exit 2; fi
case "$mode" in
  ""|--verify|--verify-compute|--verify-preview) ;;
  *) echo "usage: $0 [--compact] [--with-clang] [--verify|--verify-compute|--verify-preview]" >&2; exit 2 ;;
esac
if [[ ( -n "$dist_out" || "$with_clang" == 1 ) && -z "$mode" ]]; then
  mode=--verify
fi

host="$(uname -sm)"
case "$host" in
  "Darwin arm64")            target="macos-arm64" ;;
  "Darwin x86_64")           target="macos-x86_64" ;;
  "Linux x86_64")            target="linux-x86_64" ;;
  "Linux aarch64"|"Linux arm64") target="linux-arm64" ;;
  *) echo "Unsupported host: $host" >&2; exit 2 ;;
esac

if (( with_clang )) && [[ "$target" != macos-* && "$target" != linux-* ]]; then
  echo "The Clang companion currently requires a macOS or Linux host" >&2
  exit 2
fi

# Always let Cargo check freshness. The binary may be under a configured
# target directory or target triple even if target/release/slime exists.
echo "==> Building release slime CLI"
if [[ "$profile" == compact ]]; then
  # Keep the normal release compiler intact, even with a shared Cargo cache.
  compiler="$(CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}/compact" \
    bash tools/dist/build-compiler.sh compact "$target")"
elif [[ "$target" == linux-x86_64 ]]; then
  # Installer layout must never replace the regular release compiler.
  compiler="$(CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}/standard" \
    bash tools/dist/build-compiler.sh standard "$target")"
else
  compiler="$(bash tools/dist/build-compiler.sh standard "$target")"
fi

version="$("$compiler" --version)"
version="${version#slime }"
if ! [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][a-zA-Z0-9.+-]+)?$ ]]; then
  echo "Unexpected compiler version" >&2
  exit 1
fi
name="slime-${version}-${target}"
work="$(mktemp -d "${TMPDIR:-/tmp}/slime-dist.XXXXXX")"
trap 'rm -rf "$work"' EXIT

root="${work}/${name}"
data="${root}/share/slime"
mkdir -p "${root}/bin" "${data}/runtime" "${data}/skills/slime"

out_dir="${work}/out"
bash tools/dist/stage-compiler.sh "$compiler" "$root" "$out_dir" "${SOURCE_DATE_EPOCH:-0}"
bash tools/dist/stage-runtime.sh "$data"
python3 -B tools/dist/target_descriptors.py emit --out "${data}/targets.json"
[ -f LICENSE ] && cp LICENSE "${root}/LICENSE"

tarball="${out_dir}/${name}.tar.gz"
encoder=
if [[ "$target" == linux-x86_64 ]]; then
  encoder="$work/kit-gzip"
  cc -std=c11 -Wall -Wextra -Werror -O2 tools/dist/kit-gzip.c -ldeflate -o "$encoder"
fi
python3 -B tools/dist/pack_archive.py toolchain "$root" "${SOURCE_DATE_EPOCH:-0}" "$tarball" "$encoder"

size="$(wc -c < "$tarball" | tr -d ' ')"
mb="$(awk "BEGIN { printf \"%.2f\", ${size} / 1048576 }")"
echo "PACKAGED: ${name}.tar.gz (${size} bytes, ${mb} MiB)"
if [[ "$profile" == compact && "$size" -ge 10000000 ]]; then
  echo "ERROR: compact toolchain exceeds 10 MB decimal budget ($size bytes)" >&2
  exit 1
fi
if [ "$size" -ge 15728640 ]; then
  echo "ERROR: archive exceeds 15 MiB budget (${size} bytes)" >&2
  exit 1
fi

if (( with_clang )); then
  # Keep the optional compiler and its notices outside the size-guarded core.
  companion="$work/clang/$name"
  clang_archive="$out_dir/$name-clang.tar.gz"
  python3 -B tools/toolchain/stage.py "$companion"
  python3 -B tools/dist/pack_archive.py clang "$companion" "${SOURCE_DATE_EPOCH:-0}" "$clang_archive"
fi

if [ -n "$mode" ]; then
  iso="$(mktemp -d "${TMPDIR:-/tmp}/slime-iso.XXXXXX")"
  trap 'rm -rf "$work" "$iso"' EXIT
  tar -xzf "$tarball" -C "$iso"
  if command -v sha256sum >/dev/null 2>&1; then
    (cd "$iso/$name" && sha256sum -c SHA256SUMS >/dev/null)
  else
    (cd "$iso/$name" && shasum -a 256 -c SHA256SUMS >/dev/null)
  fi
  if (( with_clang )); then
    tar -xzf "$clang_archive" -C "$iso"
    if command -v sha256sum >/dev/null 2>&1; then
      (cd "$iso/$name" && sha256sum -c clang.sha256 >/dev/null && sha256sum -c SHA256SUMS >/dev/null)
    else
      (cd "$iso/$name" && shasum -a 256 -c clang.sha256 >/dev/null && shasum -a 256 -c SHA256SUMS >/dev/null)
    fi
    if [[ "$target" == macos-* ]]; then
      python3 -B tools/toolchain/tests/installed.py "$iso/$name"
    else
      PYBIN="$(command -v python3)"
      env -i HOME="$iso/home" PATH="$iso/$name/bin" "$PYBIN" - "$iso/$name" <<'PY'
import ctypes, subprocess, sys, tempfile
from pathlib import Path

prefix = Path(sys.argv[1]).resolve(strict=True)
cli, driver, sandbox = prefix / "bin/slime", prefix / "bin/slime-cc", prefix / "bin/slime-bindgen-sandbox"
root = prefix / "libexec/slime/llvm"
assert sandbox.is_file(), f"missing {sandbox}"
with tempfile.TemporaryDirectory(prefix="linux clang verify ") as td:
    work = Path(td)
    env = {"HOME": str(work), "PATH": str(prefix / "bin")}
    res = subprocess.check_output([driver, "clang", "-print-resource-dir"], cwd=work, env=env, text=True).strip()
    assert Path(res).resolve() == (root / "lib/clang/23").resolve(), res
    (work / "answer.slime").write_text("fn main() -> i32 { 42 }\n")
    subprocess.run([cli, "build", "answer.slime", "--release", "--out", "program"], cwd=work, env=env, check=True)
    out = subprocess.check_output([work / "program/answer"], cwd=work, env=env, text=True).strip()
    assert out == "42", out
    (work / "twice.h").write_text("#include <stdint.h>\nint32_t twice(int32_t n);\n")
    subprocess.run([cli, "bind", "twice.h", "--out", "c"], cwd=work, env=env, check=True)
    assert "twice" in (work / "c/src/lib.slime").read_text()
    (work / "c_unit.c").write_text("#include <stdint.h>\nint32_t twice(int32_t v) { return v * 2; }\n")
    subprocess.run([driver, "clang", "-shared", "-fPIC", "c_unit.c", "-o", "libtwice.so"], cwd=work, env=env, check=True)
    lib = ctypes.CDLL(str(work / "libtwice.so"))
    assert lib.twice(21) == 42
print("LINUX_CLANG_COMPANION_INSTALLED_OK")
PY
    fi
  fi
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
  if [ "$mode" != "--verify" ]; then
    cp examples/07_cpu_gpu.slime "$iso/particles.slime"
  fi
  repo="$PWD"
  if [ "$mode" = "--verify-preview" ]; then
    # Run the same host and worklet tests as Cargo, with the installed CLI
    # and SDK. Compile the test driver before isolating the home directory.
    CARGO_MANIFEST_DIR="$repo/crates/slime-cli" CARGO_BIN_EXE_slime="$bin" \
      SLIME_TEST_SDK="$iso/$name/share/slime" rustc --edition=2021 --test \
      crates/slime-cli/tests/audio_cartridges_e2e.rs -o "$iso/audio-tests"
    node "$repo/tools/dist/preview_identity.mjs" "$compiler" "$iso/$name" "$tarball"
  fi
  cd "$iso"
  unset SLIME_CACHE_DIR XDG_CACHE_HOME XDG_CONFIG_HOME XDG_DATA_HOME
  export HOME="$iso/home" TMPDIR="$iso/tmp" TMP="$iso/tmp" TEMP="$iso/tmp"
  "$bin" --version
  "$bin" guide --section overview >/dev/null 2>&1 || \
    "$bin" guide >/dev/null
  "$bin" test "$iso/pkg"
  if [ "$mode" != "--verify" ]; then
    "$bin" test particles.slime
    "$bin" build particles.slime --lib --release --target web --emit-compute --out dist
    "$bin" size --asset dist/particles.wasm --json
    node --input-type=module <<'JS'
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {loadCompute} from "./dist/particles.compute.mjs";
const wasm = readFileSync("dist/particles.wasm");
const step = await loadCompute("advance", {backend: "cpu", wasm});
try {
  assert.equal(step.backend, "cpu");
  const count = 65;
  const input = Float32Array.from({length: count * 4}, (_, i) => [i >> 2, 1, 2, 0][i % 4]);
  const output = new Float32Array(input.length + 1).fill(-777);
  await step.runInto(output, count, input, new Float32Array([0.25]));
  for (let i = 0; i < count; i++) {
    assert.deepEqual([...output.subarray(i * 4, i * 4 + 4)], [i + 0.5, 0.5, 2, -2]);
  }
  assert.equal(output.at(-1), -777);
} finally {
  step.destroy();
}
JS
    echo "ISOLATED_COMPUTE: PASS"
  fi
  if [ "$mode" = "--verify-preview" ]; then
    bash "$repo/tools/dist/verify-dispatch.sh" "$bin"
    node "$repo/bench/v06/test-plan.mjs" "$bin"
    for check in editions replay w7; do
      node "$repo/tools/dist/verify_$check.mjs" "$bin"
    done
    ./audio-tests --test-threads=1 --nocapture
    echo "ISOLATED_PREVIEW: PASS"
  fi
fi

if [ -n "$dist_out" ]; then
  archive="${name}.tar.gz"
  mkdir -p "$dist_out/symbols"
  cp "$out_dir/symbols/$archive" "$out_dir/symbols/$archive.sha256" "$dist_out/symbols/"
  cp "$tarball" "$tarball.sha256" "$dist_out/"
  if (( with_clang )); then
    cp "$clang_archive" "$clang_archive.sha256" "$dist_out/"
    echo "RETAINED: $dist_out/$name-clang.tar.gz and checksum"
  fi
  echo "RETAINED: $dist_out/$archive and $archive.sha256"
fi

# Consumers use this last line to detect truncated verification logs.
if [ -n "$mode" ]; then
  echo "ISOLATED_VERIFY: PASS"
fi
