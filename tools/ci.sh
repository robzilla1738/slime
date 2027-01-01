#!/usr/bin/env bash
# Unified Slime CI / verification ratchet script (23 gates).
# Runs:
#   1. Host toolchain smoke verification (tools/check_env.sh --verify)
#   2. Root Rust workspace binaries and doctests (all failures reported)
#   3. Root Rust workspace strict lint (`cargo clippy --workspace --all-targets -- -D warnings`)
#   4. Benchmark provenance, statistics and contract evaluator (bench/test_harness.mjs)
#   5. Web runtime self-tests
#   6. Web app bundle tests
#   7. runtime/slime-rt-c/ tests (clang, gcc, C++17 header, freestanding, ASan+UBSan)
#   8. runtime/slime-rt-native/ tests (clang, gcc, ASan+UBSan, PNG/WAV/PPM + POSIX streams)
#   9. runtime/slime-rt-native/ live X11 4-step native size ladder (tools/measure_native_ladder.sh)
#   10. importer: 32-config bounded failures on compiled order_policy.wasm + negative checks
#   11. editor: VS Code extension grammar & syntax check (tools/validate_editor.mjs)
#   12. Priority queue graph oracle in the VM and compiled WebAssembly
#   13. Slimefall compiler, VM, WebAssembly, C and JavaScript regressions
#   14. Native importer workers and exact deduplication
#   15. Order service durability, faults and independent model
#   16. Lens CLI, C11 and C++17 against compiled Slime
#   17. Slime standard library examples and native host services
#   18. Owned index verification and repeated cleanup
#   19. Streaming JSON across chunk boundaries
#   20. Compiler-verified code blocks in skills/slime/SKILL.md and docs/spec/*.md
#   21. Exact-commit CI result gate and workflow wiring regression tests
#   22. Release-mode mixed and repository-wide editor differential tests
#   23. Runtime contracts, declaration checks, Slime binding freshness and ASan/TSan/UBSan
set -u

RUNTIME_ONLY=0
for arg in "$@"; do
  case "$arg" in
    --runtime-only) RUNTIME_ONLY=1 ;;
    -h|--help)
      sed -n '2,26p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 2
      ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$ROOT" || exit 1
if [[ ${SLIME_STANDALONE_TARGET_DIR-/} != /* ]]; then
  echo "SLIME_STANDALONE_TARGET_DIR must be absolute" >&2
  exit 2
fi

PASS=0
FAIL=0
RESULTS=()

# Never discard or alter changes that were already in the worktree. Snapshot every
# tracked/untracked change before the check and verify it is byte-identical at exit.
WORKTREE_GUARD_DIR=""
worktree_snapshot() {
  python3 - "$1" <<'PY'
import hashlib
import subprocess
import sys
from pathlib import Path

out = Path(sys.argv[1])
raw = subprocess.run(
    ["git", "status", "--porcelain=v1", "-z", "--untracked-files=all"],
    capture_output=True, check=True,
).stdout
parts = raw.split(b"\0")
entries = []
i = 0
while i < len(parts):
    item = parts[i]
    if not item:
        i += 1
        continue
    code = item[:2].decode("utf-8", "replace")
    path = item[3:].decode("utf-8", "replace")
    if code[0] in ("R", "C"):
        old = parts[i + 1].decode("utf-8", "replace")
        i += 1
        entries.append((code, f"{old} -> {path}", path, old))
    else:
        entries.append((code, path, path, None))
    i += 1

def digest(rel):
    path = Path(rel)
    if path.is_symlink():
        return "symlink:" + str(path.readlink())
    if path.is_file():
        return hashlib.sha256(path.read_bytes()).hexdigest()
    if path.exists():
        return "other"
    return "missing"

lines = []
for code, label, path, old in sorted(entries, key=lambda row: row[1]):
    line = f"{code}\t{label}\t{digest(path)}"
    if old:
        line += f"\told={digest(old)}"
    lines.append(line)
out.write_text("\n".join(lines) + ("\n" if lines else ""), encoding="utf-8")
PY
}

if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  WORKTREE_GUARD_DIR="$(mktemp -d "${TMPDIR:-/tmp}/slime-ci-worktree.XXXXXX")" || exit 1
  if ! worktree_snapshot "$WORKTREE_GUARD_DIR/before.txt"; then
    echo "ERROR: cannot snapshot the worktree before checks" >&2
    rm -rf "$WORKTREE_GUARD_DIR"
    exit 1
  fi
  finish() {
    rc=$?
    if [ -n "$WORKTREE_GUARD_DIR" ] && [ -d "$WORKTREE_GUARD_DIR" ]; then
      if ! worktree_snapshot "$WORKTREE_GUARD_DIR/after.txt"; then
        echo "ERROR: cannot verify the worktree after checks" >&2
        [ "$rc" -eq 0 ] && rc=1
      elif ! cmp -s "$WORKTREE_GUARD_DIR/before.txt" "$WORKTREE_GUARD_DIR/after.txt"; then
        echo "ERROR: worktree changed during checks; existing changes were not preserved:" >&2
        diff -u "$WORKTREE_GUARD_DIR/before.txt" "$WORKTREE_GUARD_DIR/after.txt" | sed -n '1,80p' >&2 || true
        [ "$rc" -eq 0 ] && rc=1
      fi
      rm -rf "$WORKTREE_GUARD_DIR"
    fi
    exit "$rc"
  }
  trap finish EXIT
fi

run_step() {
  local label="$1"
  shift
  echo ""
  echo "==> $label"
  if "$@"; then
    PASS=$((PASS + 1))
    RESULTS+=("[PASS] $label")
  else
    FAIL=$((FAIL + 1))
    RESULTS+=("[FAIL] $label")
  fi
}

run_c_suite() {
  local tmp rc=0
  tmp="$(mktemp -d "${TMPDIR:-/tmp}/slime-ci-c.XXXXXX")" || return 1

  if ! (
    clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic \
      runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_slime_rt.c -o "$tmp/t_clang" && "$tmp/t_clang" || exit 1
    gcc -std=c11 -O2 -Wall -Wextra -Werror -pedantic \
      runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_slime_rt.c -o "$tmp/t_gcc" && "$tmp/t_gcc" || exit 1
    clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -pthread \
      runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-tasks/test_slime_tasks.c -lm \
      -o "$tmp/t_tasks" && "$tmp/t_tasks" || exit 1
    clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -pthread \
      runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-tasks/test_slime_tasks_v007.c -lm \
      -o "$tmp/t_channels" && "$tmp/t_channels" || exit 1
    for suite in io nested; do
      clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -pthread \
        runtime/slime-rt-tasks/slime_tasks.c "runtime/slime-rt-tasks/test_slime_tasks_${suite}.c" -lm \
        -o "$tmp/t_$suite" && "$tmp/t_$suite" || exit 1
    done
    # These tests instrument stack reservations and task lifetimes directly.
    for suite in fiber_cache lifetime; do
      clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -pthread \
        "runtime/slime-rt-tasks/test_slime_tasks_${suite}.c" -lm \
        -o "$tmp/t_$suite" && "$tmp/t_$suite" || exit 1
    done
    # This test includes the implementation to deny allocations after task admission.
    clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread \
      -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all \
      runtime/slime-rt-tasks/test_slime_tasks_queue.c -lm \
      -o "$tmp/t_queue" && "$tmp/t_queue" || exit 1
    clang++ -std=c++17 -Wall -Wextra -Werror -fsyntax-only -Iruntime/slime-rt-c -Iruntime/slime-rt-tasks -x c++ - << 'EOF' || exit 1
#include "slime_rt.h"
#include "slime_tasks.h"
static_assert(offsetof(slime_task_frame_t, bytes) == 16, "task frame ABI");
static_assert(sizeof(SlimeId) == 8, "id");
static_assert(sizeof(SlimeMat4) == 64, "mat4");
int main() { return SLIME_TRAP_OK; }
EOF
    clang -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding \
      -c runtime/slime-rt-c/slime_rt.c -o "$tmp/slime_rt_free.o" || exit 1
    local undef
    undef="$(nm -u "$tmp/slime_rt_free.o")"
    if [ -n "$undef" ]; then
      echo "ERROR: freestanding slime_rt.o has undefined symbols: $undef" >&2
      exit 1
    fi
    clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=address,undefined -fno-omit-frame-pointer \
      runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_slime_rt.c -o "$tmp/t_asan" && "$tmp/t_asan" || exit 1
    clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread -fsanitize=address,undefined -fno-omit-frame-pointer \
      -DSLIME_IO_NO_RECORD \
      runtime/slime-rt-io/slime_io.c runtime/slime-rt-io/slime_io_v1.c runtime/slime-rt-io/slime_net_v1.c \
      runtime/slime-rt-io/slime_cap_fs.c runtime/slime-rt-io/slime_cap_net.c runtime/slime-rt-io/test_slime_caps.c \
      -o "$tmp/t_caps" && "$tmp/t_caps" || exit 1
    clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread -fsanitize=address,undefined -fno-omit-frame-pointer \
      runtime/slime-rt-store/slime_store.c runtime/slime-rt-store/slime_cap_db.c runtime/slime-rt-store/test_slime_cap_db.c \
      -lsqlite3 -o "$tmp/t_cap_db" && "$tmp/t_cap_db" || exit 1
  ); then
    rc=1
  fi

  rm -rf "$tmp"
  return "$rc"
}

run_native_suite() {
  local tmp rc=0
  tmp="$(mktemp -d "${TMPDIR:-/tmp}/slime-ci-native.XXXXXX")" || return 1

  if ! (
    clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic \
      runtime/slime-rt-c/slime_rt.c runtime/slime-rt-native/slime_native_host.c runtime/slime-rt-native/test_native_host.c \
      -o "$tmp/n_clang" && "$tmp/n_clang" "$tmp" || exit 1
    gcc -std=c11 -O2 -Wall -Wextra -Werror -pedantic \
      runtime/slime-rt-c/slime_rt.c runtime/slime-rt-native/slime_native_host.c runtime/slime-rt-native/test_native_host.c \
      -o "$tmp/n_gcc" && "$tmp/n_gcc" || exit 1
    clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=address,undefined -fno-omit-frame-pointer \
      runtime/slime-rt-c/slime_rt.c runtime/slime-rt-native/slime_native_host.c runtime/slime-rt-native/test_native_host.c \
      -o "$tmp/n_asan" && "$tmp/n_asan" || exit 1
    clang++ -std=c++17 -Wall -Wextra -Werror -fsyntax-only -Iruntime/slime-rt-native -x c++ - << 'EOF' || exit 1
#include "slime_native_host.h"
#include "slime_streams.h"
int main() { return SLIME_TRAP_OK + SLIME_STREAM_OK; }
EOF
    clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic \
      runtime/slime-rt-native/slime_streams.c runtime/slime-rt-native/test_streams.c \
      -o "$tmp/s_clang" && "$tmp/s_clang" "$tmp" || exit 1
    gcc -std=c11 -O2 -Wall -Wextra -Werror -pedantic \
      runtime/slime-rt-native/slime_streams.c runtime/slime-rt-native/test_streams.c \
      -o "$tmp/s_gcc" && "$tmp/s_gcc" "$tmp" || exit 1
    clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=address,undefined -fno-omit-frame-pointer \
      runtime/slime-rt-native/slime_streams.c runtime/slime-rt-native/test_streams.c \
      -o "$tmp/s_asan" && "$tmp/s_asan" "$tmp" || exit 1

    python3 - "$tmp" << 'EOF' || exit 1
import os, struct, sys, wave, zlib

d = sys.argv[1]
ppm_path = os.path.join(d, "scene.ppm")
png_path = os.path.join(d, "scene.png")
wav_path = os.path.join(d, "synth.wav")

# Verify binary P6 PPM.
ppm = open(ppm_path, "rb").read()
assert ppm.startswith(b"P6\n160 120\n255\n"), "bad PPM header"
assert len(ppm) == len(b"P6\n160 120\n255\n") + 160 * 120 * 3, "bad PPM size"

# Verify PNG signature, CRCs, IHDR, zlib IDAT stream, and decompressed scanline length.
png = open(png_path, "rb").read()
assert png[:8] == b"\x89PNG\r\n\x1a\n", "bad PNG signature"
pos = 8
idat = bytearray()
saw_ihdr = saw_iend = False
while pos < len(png):
    length = struct.unpack(">I", png[pos:pos+4])[0]
    ctype = png[pos+4:pos+8]
    data = png[pos+8:pos+8+length]
    crc = struct.unpack(">I", png[pos+8+length:pos+12+length])[0]
    assert (zlib.crc32(ctype + data) & 0xFFFFFFFF) == crc, f"CRC mismatch in {ctype!r}"
    if ctype == b"IHDR":
        w, h, bd, ct = struct.unpack(">IIBB", data[:10])
        assert (w, h, bd, ct) == (160, 120, 8, 6), f"bad IHDR {(w,h,bd,ct)}"
        saw_ihdr = True
    elif ctype == b"IDAT":
        idat.extend(data)
    elif ctype == b"IEND":
        saw_iend = True
    pos += 12 + length
assert saw_ihdr and saw_iend, "missing IHDR or IEND"
raw = zlib.decompress(bytes(idat))
assert len(raw) == (1 + 160 * 4) * 120, f"bad raw PNG len {len(raw)}"

# Verify RIFF/WAVE 48 kHz 16-bit stereo PCM.
with wave.open(wav_path, "rb") as wf:
    assert wf.getnchannels() == 2
    assert wf.getsampwidth() == 2
    assert wf.getframerate() == 48000
    assert wf.getnframes() == 4800
print("Artifacts verified: scene.ppm, scene.png (valid CRC+zlib RGBA), synth.wav (48kHz stereo PCM16).")
EOF
  ); then
    rc=1
  fi

  rm -rf "$tmp"
  return "$rc"
}

run_importer_compiled_gate() {
  local tmp rc=0
  tmp="$(mktemp -d "${TMPDIR:-/tmp}/slime-ci-importer.XXXXXX")" || return 1

  if ! (
    # Always ensure an up-to-date slime CLI binary exists (rebuild unless --runtime-only with existing bin).
    if [ "$RUNTIME_ONLY" -eq 0 ] || [ ! -x target/debug/slime ]; then
      cargo build --quiet -p slime-cli --bin slime || exit 1
    fi

    # Build a fresh copy of packages/order_policy inside /tmp so slime.lock never dirties git status.
    cp -r packages/order_policy "$tmp/order_policy" || exit 1
    rm -f "$tmp/order_policy/slime.lock"
    ./target/debug/slime build "$tmp/order_policy" --lib --target web --release -o "$tmp/out" || exit 1

    local wasm="$tmp/out/order_policy.wasm"
    if [ ! -f "$wasm" ]; then
      echo "ERROR: expected compiled order_policy.wasm at $wasm" >&2
      exit 1
    fi

    # 1. Compiled 32-config bounded-failure gate (strictly requires compiled WASM, prints backend + SHA-256).
    local out
    out="$(node apps/slime_importer/clients/test_bounded_failures.mjs --compiled --wasm "$wasm")" || exit 1
    echo "$out"
    echo "$out" | grep -q "backend=compiled-wasm" || { echo "ERROR: missing backend=compiled-wasm marker" >&2; exit 1; }
    echo "$out" | grep -q "configs_backend=32/32" || { echo "ERROR: not all 32 configs used compiled backend" >&2; exit 1; }
    echo "$out" | grep -qE "sha256=[0-9a-f]{64}" || { echo "ERROR: missing compiled WASM SHA-256" >&2; exit 1; }

    # 2. Browser/Node client fixture against the same compiled WASM.
    node apps/slime_importer/clients/web_client.mjs "$wasm" || exit 1

    # 3. Full negative self-test suite (10 checks: missing/malformed/truncated WASM + wrong/mutated policy).
    node apps/slime_importer/clients/test_bounded_failures.mjs --test-negative --wasm "$wasm" || exit 1

    # 4. Direct shell proof that missing or malformed WASM fails the compiled gate loudly.
    if node apps/slime_importer/clients/test_bounded_failures.mjs --compiled --wasm "$tmp/does_not_exist.wasm" >/dev/null 2>&1; then
      echo "ERROR: missing WASM unexpectedly succeeded!" >&2
      exit 1
    fi
    printf 'NOT_A_VALID_WASM_MODULE' > "$tmp/malformed.wasm"
    if node apps/slime_importer/clients/test_bounded_failures.mjs --compiled --wasm "$tmp/malformed.wasm" >/dev/null 2>&1; then
      echo "ERROR: malformed WASM unexpectedly succeeded!" >&2
      exit 1
    fi
    echo "Compiled-WASM negative checks verified (missing + malformed rejected)."
  ); then
    rc=1
  fi

  rm -rf "$tmp"
  return "$rc"
}

run_lens_gate() {
  tools/build_lens_native.sh --cli-only && tools/test_lens_native.sh
}

run_everyday_gate() {
  python3 -B tools/tests/test_r18.py &&
    cargo build --locked --release -p slime-cli --bin slime &&
    python3 -B tools/ci_everyday.py --slime "${CARGO_TARGET_DIR:-target}/release/slime"
}

run_step "toolchain: tools/check_env.sh --verify" ./tools/check_env.sh --verify

if [ "$RUNTIME_ONLY" -eq 0 ]; then
  if [ -f Cargo.toml ]; then
    # Separate wall-clock steal-sensitive timing budgets into tools/perf_gate.sh (release mode).
    if [[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_OS:-}" == Linux ]]; then
      run_step "rust workspace: all binaries and doctests" \
        env SLIME_ENFORCE_TIMING=0 bash tools/ci_linux_workspace.sh
    else
      run_step "rust workspace: cargo test --workspace --no-fail-fast" \
        env SLIME_ENFORCE_TIMING=0 cargo test --workspace --no-fail-fast
    fi
    run_step "editor navigation: 10,000 mixed edits and 100,000 repository edits" \
      env -u R13_ATTACK_FILES -u R13_ATTACK_EDITS -u R13_ATTACK_SEED \
      cargo test --locked --release -p slime-db --test editor_identity --test r13_repo_attack -- --nocapture
    run_step "everyday: frozen answers and one repair" run_everyday_gate
    run_step "rust workspace: cargo clippy --workspace --all-targets -- -D warnings" \
      cargo clippy --workspace --all-targets -- -D warnings
  fi

  run_step "standard library and host services" tools/test_std.sh
  run_step "Lens CLI and native embedding" run_lens_gate
  run_step "native importer and bounded workers" tools/build_importer.sh --test
  run_step "durable order service and failure model" tools/check_order_service.sh
  run_step "Slimefall: expected values and check/build agreement" node tools/slimefall/run.mjs
  run_step "owned index: VM and WebAssembly" node packages/owned_index/check.mjs
  run_step "streaming JSON: WebAssembly split inputs" node packages/stream_parser/check.mjs
  run_step "benchmarks: provenance, statistics and evaluator" node bench/test_harness.mjs
  run_step "docs: tools/check_docs_codeblocks.sh" ./tools/check_docs_codeblocks.sh
  run_step "spec: tools/spec_facts.py --check" python3 tools/spec_facts.py --check
  run_step "spec: tools/tests/test_spec_facts.py" python3 -B -m unittest tools/tests/test_spec_facts.py
  run_step "docs: offline help reproducible" python3 -B tools/q05/build_offline_help.py --check
  run_step "ci: exact-commit result gate and workflow wiring" \
    node --test --test-reporter=tap tools/tests/*.test.mjs

  # Detect and verify any standalone [workspace] crates not yet joined into root Cargo.toml.
  for manifest in crates/*/Cargo.toml; do
    [ -f "$manifest" ] || continue
    if grep -q '^\[workspace\]' "$manifest"; then
      crate_dir="$(dirname "$manifest")"
      standalone=(--manifest-path "$manifest")
      if [[ -n "${SLIME_STANDALONE_TARGET_DIR:-}" ]]; then
        standalone+=(--target-dir "$SLIME_STANDALONE_TARGET_DIR/${crate_dir##*/}")
      fi
      run_step "standalone ($crate_dir): cargo test" cargo test "${standalone[@]}"
      run_step "standalone ($crate_dir): cargo clippy -D warnings" \
        cargo clippy "${standalone[@]}" --all-targets -- -D warnings
    fi
  done
fi

run_runtime_contracts_suite() {
  python3 runtime/contracts/check_contracts.py &&
    python3 runtime/contracts/test_contracts.py &&
    python3 runtime/contracts/run_sanitizers.py --selftest &&
    python3 runtime/contracts/run_sanitizers.py
}

run_step "runtime-web: self_test.mjs" node runtime/slime-rt-web/self_test.mjs
run_step "runtime-web: test_app_bundle.mjs" node runtime/slime-rt-web/test_app_bundle.mjs
run_step "runtime-c: clang/gcc/C++17/tasks/freestanding/ASan+UBSan" run_c_suite
run_step "runtime-native: clang/gcc/ASan+UBSan/PPM+PNG+WAV/streams" run_native_suite
run_step "runtime-contracts: contracts + ASan/TSan/UBSan every runtime test" run_runtime_contracts_suite
run_step "runtime-native-x11: tools/measure_native_ladder.sh" ./tools/measure_native_ladder.sh
run_step "importer: 32-config bounded failures (compiled order_policy.wasm)" run_importer_compiled_gate
run_step "editor: tools/validate_editor.mjs" node tools/validate_editor.mjs
run_step "priority queue: VM and compiled WebAssembly graph oracle" node packages/priority_queue/tests/graphs.mjs

echo ""
echo "=== Slime CI Summary ($PASS passed, $FAIL failed) ==="
for line in "${RESULTS[@]}"; do
  echo "  $line"
done

[ "$FAIL" -eq 0 ]
