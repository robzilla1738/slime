#!/usr/bin/env bash
# Check host toolchain requirements for Slime native, WebAssembly, and shader builds.
# Usage:
#   tools/check_env.sh           # Check required and optional host tools
#   tools/check_env.sh --verify  # Also run tiny native + wasm32 LLVM IR smoke tests
#   tools/check_env.sh --quiet   # Suppress OK lines, only report warnings/errors

set -u

VERIFY=0
QUIET=0

for arg in "$@"; do
  case "$arg" in
    --verify) VERIFY=1 ;;
    --quiet)  QUIET=1 ;;
    -h|--help)
      sed -n '2,6p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 2
      ;;
  esac
done

MISSING_REQUIRED=0

ok() {
  if [ "$QUIET" -eq 0 ]; then
    printf "  [ok]      %-14s %s\n" "$1" "$2"
  fi
}

warn() {
  printf "  [opt]     %-14s %s\n" "$1" "$2"
}

fail() {
  printf "  [MISSING] %-14s %s\n" "$1" "$2" >&2
  MISSING_REQUIRED=1
}

first_version() {
  "$1" --version 2>&1 | head -n 1 | tr -d '\r'
}

check_req() {
  local bin="$1"
  local hint="$2"
  if command -v "$bin" >/dev/null 2>&1; then
    ok "$bin" "$(first_version "$bin") ($(command -v "$bin"))"
  else
    fail "$bin" "$hint"
  fi
}

check_opt() {
  local bin="$1"
  local hint="$2"
  if command -v "$bin" >/dev/null 2>&1; then
    ok "$bin" "$(first_version "$bin") ($(command -v "$bin"))"
  else
    warn "$bin" "missing (optional) — $hint"
  fi
}

detect_install_prefix() {
  if command -v apt-get >/dev/null 2>&1; then
    echo "sudo apt-get install -y"
  elif command -v brew >/dev/null 2>&1; then
    echo "brew install"
  elif command -v dnf >/dev/null 2>&1; then
    echo "sudo dnf install -y"
  elif command -v pacman >/dev/null 2>&1; then
    echo "sudo pacman -S --needed"
  else
    echo "install package:"
  fi
}

PKG="$(detect_install_prefix)"

if [ "$QUIET" -eq 0 ]; then
  echo "Slime Toolchain Check ($(uname -s) $(uname -m))"
  echo "Required tools:"
fi

resolve_first() {
  for candidate in "$@"; do
    if command -v "$candidate" >/dev/null 2>&1; then
      command -v "$candidate"
      return 0
    fi
  done
  return 1
}

check_req rustc   "Install Rust via https://rustup.rs"
check_req cargo   "Install Rust/Cargo via https://rustup.rs"
check_req clang   "${PKG} clang"
WASM_LD_BIN="$(resolve_first wasm-ld wasm-ld-18 wasm-ld-19 wasm-ld-20 wasm-ld-21 wasm-ld-22 wasm-ld-23 || true)"
if [ -n "$WASM_LD_BIN" ]; then
  ok "wasm-ld" "$(first_version "$WASM_LD_BIN") ($WASM_LD_BIN)"
else
  fail "wasm-ld" "${PKG} lld"
fi
check_req node    "Install Node.js 18+ (https://nodejs.org or ${PKG} nodejs)"
check_req python3 "${PKG} python3"

# Check native lld / linker availability (accept versioned Ubuntu ld.lld-N).
LD_LLD_BIN="$(resolve_first ld.lld lld ld.lld-18 ld.lld-19 ld.lld-20 ld.lld-21 ld.lld-22 ld.lld-23 || true)"
if [ -n "$LD_LLD_BIN" ]; then
  ok "$(basename "$LD_LLD_BIN")" "$(first_version "$LD_LLD_BIN") ($LD_LLD_BIN)"
else
  fail "ld.lld" "${PKG} lld"
fi

# Check LLVM IR CLI tools (useful for verifying/optimizing emitted .ll).
if [ "$QUIET" -eq 0 ]; then
  echo "Optional / recommended tools:"
fi
check_opt llc         "${PKG} llvm"
check_opt opt         "${PKG} llvm"
check_opt wasm-opt    "${PKG} binaryen (for aggressive wasm size optimization)"
check_opt wasm-objdump "${PKG} wabt"
check_opt wat2wasm    "${PKG} wabt"
check_opt spirv-val   "${PKG} spirv-tools (for external Khronos SPIR-V shader validation)"
check_opt gdb         "${PKG} gdb (for DWARF native source debugging)"
check_opt gzip        "${PKG} gzip"

# Report installed rustc wasm target status (informational).
if command -v rustup >/dev/null 2>&1; then
  if rustup target list --installed 2>/dev/null | grep -q '^wasm32-unknown-unknown$'; then
    ok "rust-wasm32" "wasm32-unknown-unknown target installed"
  else
    warn "rust-wasm32" "not installed (only needed if compiling Rust itself to wasm; run: rustup target add wasm32-unknown-unknown)"
  fi
fi

# Verify clang major matches lld major if both exist (avoids subtle flag mismatches).
if command -v clang >/dev/null 2>&1 && [ -n "$WASM_LD_BIN" ]; then
  CLANG_VER="$(clang --version 2>/dev/null | grep -oE '[0-9]+\.[0-9]+\.[0-9]+' | head -n 1 || true)"
  WASM_LD_VER="$("$WASM_LD_BIN" --version 2>/dev/null | grep -oE '[0-9]+\.[0-9]+\.[0-9]+' | head -n 1 || true)"
  if [ -n "$CLANG_VER" ] && [ -n "$WASM_LD_VER" ]; then
    CLANG_MAJ="${CLANG_VER%%.*}"
    WASM_LD_MAJ="${WASM_LD_VER%%.*}"
    if [ "$CLANG_MAJ" != "$WASM_LD_MAJ" ]; then
      warn "llvm-align" "clang ${CLANG_VER} and wasm-ld ${WASM_LD_VER} major versions differ"
    else
      ok "llvm-align" "clang and wasm-ld aligned on LLVM ${CLANG_MAJ}"
    fi
  fi
fi

# Check optional ASan + UBSan runtime availability for native fuzzing/sanitization.
if command -v clang >/dev/null 2>&1; then
  ASAN_TMP="$(mktemp "${TMPDIR:-/tmp}/slime-asan-check.XXXXXX")"
  ASAN_MAJ="$(clang --version 2>/dev/null | grep -oE '[0-9]+' | head -n 1 || true)"
  if printf 'int main(void) { return 0; }\n' | clang -fsanitize=address,undefined -x c - -o "$ASAN_TMP" >/dev/null 2>&1; then
    ok "asan-ubsan" "clang -fsanitize=address,undefined linkable"
  else
    warn "asan-ubsan" "missing sanitizer runtime (optional) — ${PKG} libclang-rt-${ASAN_MAJ:-18}-dev"
  fi
  rm -f "$ASAN_TMP"
fi

if [ "$MISSING_REQUIRED" -ne 0 ]; then
  echo "" >&2
  echo "ERROR: one or more required tools are missing." >&2
  exit 1
fi

if [ "$VERIFY" -eq 1 ]; then
  if [ "$QUIET" -eq 0 ]; then
    echo "Running LLVM IR end-to-end smoke checks:"
  fi
  WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/slime-env-check.XXXXXX")"
  trap 'rm -rf "$WORK_DIR"' EXIT

  cat > "$WORK_DIR/smoke.ll" << 'EOF'
define i32 @slime_add(i32 %a, i32 %b) {
entry:
  %sum = add i32 %a, %b
  ret i32 %sum
}

define i32 @main() {
entry:
  %r = call i32 @slime_add(i32 20, i32 22)
  %ok = sub i32 %r, 42
  ret i32 %ok
}
EOF

  if ! clang -O3 -x ir "$WORK_DIR/smoke.ll" -o "$WORK_DIR/smoke_native" 2>"$WORK_DIR/native.err"; then
    fail "smoke-native" "clang -O3 failed: $(cat "$WORK_DIR/native.err")"
  elif ! "$WORK_DIR/smoke_native"; then
    fail "smoke-native" "native binary exited non-zero"
  else
    ok "smoke-native" "compiled & ran x86-64/native binary ($(wc -c < "$WORK_DIR/smoke_native" | tr -d ' ') bytes)"
  fi

  if ! clang --target=wasm32-unknown-unknown -O3 -nostdlib -Wl,--no-entry -Wl,--export-all -x ir "$WORK_DIR/smoke.ll" -o "$WORK_DIR/smoke.wasm" 2>"$WORK_DIR/wasm.err"; then
    fail "smoke-wasm" "clang wasm32 compile failed: $(cat "$WORK_DIR/wasm.err")"
  else
    WASM_RES="$(node -e "
      const fs = require('node:fs');
      const bytes = fs.readFileSync(process.argv[1]);
      WebAssembly.instantiate(bytes).then(({ instance }) => {
        const v = instance.exports.slime_add(20, 22);
        if (v !== 42) process.exit(2);
        console.log(bytes.length + ' bytes, slime_add(20,22)=' + v);
      }).catch((e) => { console.error(e); process.exit(3); });
    " "$WORK_DIR/smoke.wasm" 2>&1)"
    if [ $? -eq 0 ]; then
      ok "smoke-wasm" "$WASM_RES"
    else
      fail "smoke-wasm" "node execution failed: $WASM_RES"
    fi
  fi

  if [ "$MISSING_REQUIRED" -ne 0 ]; then
    exit 1
  fi
fi

if [ "$QUIET" -eq 0 ]; then
  echo "All required Slime toolchain checks passed."
fi
exit 0
