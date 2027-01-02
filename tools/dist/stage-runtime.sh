#!/usr/bin/env bash
# Installed CLI commands find these sources relative to share/slime.
# Pass --features <comma-separated list> to stage only selected host runtimes.
# Defaults to "all" so full SDK and toolchain archives keep every runtime.
set -euo pipefail

features="all"
if [[ "${1:-}" == "--features" ]]; then
  features="${2:?expected comma-separated feature list after --features}"
  shift 2
fi
data="${1:?expected share/slime directory}"
if [[ ${SLIME_STANDALONE_TARGET_DIR-/} != /* ]]; then
  echo "SLIME_STANDALONE_TARGET_DIR must be absolute" >&2
  exit 2
fi

stage_io=0 stage_net=0 stage_http=0 stage_tasks=0 stage_record=0
stage_store=0 stage_app=0 stage_tls=0 stage_desktop=0 stage_clap=0 stage_examples=0
if [[ -z "$features" || "$features" == ,* || "$features" == *, || "$features" == *,,* ]]; then
  echo "invalid runtime feature list: '$features' (expected non-empty comma-separated list)" >&2
  exit 2
fi
IFS=',' read -r -a requested <<< "$features"
for feat in "${requested[@]}"; do
  case "$feat" in
    all)
      stage_io=1 stage_net=1 stage_http=1 stage_tasks=1 stage_record=1
      stage_store=1 stage_app=1 stage_tls=1 stage_desktop=1 stage_clap=1 stage_examples=1
      ;;
    core) ;;
    io) stage_io=1 ;;
    net) stage_net=1 ;;
    http) stage_http=1 ;;
    tasks) stage_tasks=1 ;;
    record) stage_record=1 ;;
    store) stage_store=1 ;;
    app) stage_app=1 ;;
    tls) stage_tls=1 ;;
    desktop) stage_desktop=1 ;;
    clap) stage_clap=1 ;;
    examples) stage_examples=1 ;;
    *)
      echo "unknown runtime feature: $feat (expected all,core,io,net,http,tasks,record,store,app,tls,desktop,clap,examples)" >&2
      exit 2
      ;;
  esac
done

shopt -s nullglob
copy_rt_dir() {
  local dir="runtime/$1"
  mkdir -p "$data/$dir"
  # Keep library sources, headers and the one installed smoke test below.
  local sources=()
  for source in "$dir"/*.{h,c,hpp,m}; do
    [[ "$source" == */test_*.c || "$source" == */bench_*.c ]] || sources+=("$source")
  done
  cp "${sources[@]}" "$data/$dir/"
}

copy_rt_dir slime-rt-c
copy_rt_dir slime-rt-native
# slime-smoke compiles this C driver against the installed streams API.
cp runtime/slime-rt-native/test_streams.c "$data/runtime/slime-rt-native/"

if (( stage_io || stage_net || stage_http )); then
  mkdir -p "$data/runtime/slime-rt-io"
  if (( stage_io )); then
    cp runtime/slime-rt-io/{slime_io.h,slime_io.c,slime_io_v1.h,slime_io_v1.c,slime_cap_clock.c,slime_cap_fs.c,slime_cap_process.c} "$data/runtime/slime-rt-io/"
  fi
  if (( stage_net )); then
    cp runtime/slime-rt-io/{slime_io.h,slime_io_v1.h,slime_net_v1.c,slime_cap_net.c} "$data/runtime/slime-rt-io/"
  fi
  if (( stage_http )); then
    cp runtime/slime-rt-io/{slime_http_v1.h,slime_handle_table.h,slime_cap_http.c,slime_cap_ws.c} "$data/runtime/slime-rt-io/"
  fi
fi

(( stage_tasks )) && copy_rt_dir slime-rt-tasks
if (( stage_record )); then
  copy_rt_dir slime-rt-record
  copy_rt_dir slime-rt-checkpoint
fi
(( stage_store )) && copy_rt_dir slime-rt-store
(( stage_app )) && copy_rt_dir slime-rt-app
(( stage_tls )) && copy_rt_dir slime-rt-tls

if (( stage_desktop )); then
  # The installed native app builder also compiles the SDL window adapter.
  # slime_desktop_v1.h includes ../slime-rt-io/slime_io.h directly.
  if (( ! stage_io && ! stage_net )); then
    mkdir -p "$data/runtime/slime-rt-io"
    cp runtime/slime-rt-io/slime_io.h "$data/runtime/slime-rt-io/"
  fi
  desktop=runtime/slime-rt-desktop
  mkdir -p "$data/$desktop/fonts"
  cp "$desktop"/slime_*.{c,h,m} "$data/$desktop/"
  cp "$desktop"/fonts/{DejaVuSans.ttf,LICENSE.DejaVu} "$data/$desktop/fonts/"
fi

mkdir -p "$data/skills/slime" "$data/contracts"
if (( stage_clap )); then
  clap=runtime/slime-rt-clap
  mkdir -p "$data/$clap"
  cp "$clap"/{slime_clap_shim.c,slime_clap_hotswap.h,LICENSE.clap} "$data/$clap/"
  cp -R "$clap/include" "$data/$clap/"
fi
cp skills/slime/SKILL.md "$data/skills/slime/"
cp contracts/v007_ops.toml "$data/contracts/"
if [[ -d onboarding ]]; then
  cp -R onboarding "$data/onboarding"
fi

if (( stage_examples )); then
  # The installed example and slime new use the same explicit file list.
  while IFS= read -r file; do
    mkdir -p "$data/$(dirname "$file")"
    cp "$file" "$data/$file"
  done < apps/dispatch/example.files
fi

if (( stage_http )); then
  # Native HTTP and WebSocket programs link this host archive offline.
  ffi=crates/slime-net/ffi
  target="$ffi/target"
  if [[ -n "${SLIME_STANDALONE_TARGET_DIR:-}" ]]; then
    target="$SLIME_STANDALONE_TARGET_DIR/slime-net-ffi"
  fi
  cargo build --offline --locked --release --manifest-path "$ffi/Cargo.toml" --target-dir "$target"
  mkdir -p "$data/lib"
  # Keep the no_std parser archive independent. Only programs using h3
  # link the combined Rust transport and HTTP parser archive.
  stage_archive() {
    local input="$1" output="$2"
    if [[ "$(uname -s)" == Darwin ]]; then
      # Darwin strip rewrites ar member dates and owner IDs on each invocation.
      # Keep identical runtime payloads byte-comparable across compiler profiles.
      ZERO_AR_DATE=1 /usr/bin/strip -S -x -o "$data/lib/$output" "$input"
    else
      strip --strip-debug --discard-locals -o "$data/lib/$output" "$input"
    fi
  }
  stage_archive "$target/release/libslime_net_ffi.a" libslime_net_ffi.a
  (
    # Source paths occur in panic messages and C assertions as well as debug sections.
    if [[ -z ${CARGO_ENCODED_RUSTFLAGS+x} && -n ${RUSTFLAGS:-} ]]; then
      read -r -a flags <<< "$RUSTFLAGS"
      CARGO_ENCODED_RUSTFLAGS=$(IFS=$'\x1f'; printf '%s' "${flags[*]}")
    fi
    for mapping in "$HOME=/home/build" "${CARGO_HOME:-$HOME/.cargo}=/cargo" "$(pwd -P)=/src/slime"; do
      CARGO_ENCODED_RUSTFLAGS+="${CARGO_ENCODED_RUSTFLAGS:+$'\x1f'}--remap-path-prefix=$mapping"
    done
    export CARGO_ENCODED_RUSTFLAGS
    export CFLAGS="${CFLAGS:-} -ffile-prefix-map=${CARGO_HOME:-$HOME/.cargo}=/cargo"
    cargo build --offline --locked --release --features secure-h3 --manifest-path "$ffi/Cargo.toml" --target-dir "$target/h3"
    # Darwin strip rewrites assembler relocations in this archive; keep local
    # symbols on macOS, and discard compiler-local labels on Linux.
    strip_flags=(--strip-debug --enable-deterministic-archives)
    [[ "$(uname -s)" == Darwin ]] || strip_flags+=(--discard-locals)
    llvm-strip "${strip_flags[@]}" \
      -o "$data/lib/libslime_net_h3_ffi.a" "$target/h3/release/libslime_net_ffi.a"
  )
fi
